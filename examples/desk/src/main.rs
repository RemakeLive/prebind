#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read as _};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

include!("../.prebind/modules.rs");

const SOURCE: &[u8] = include_bytes!("sample.png");
const MAX_PNG: usize = 160 * 1024;
const HISTORY_FILE: &str = "prebind-desk-v1.sqlite3";
const SIZES: [(&str, u32, u32); 3] = [("Small", 16, 12), ("Medium", 96, 72), ("Large", 192, 144)];
#[allow(unexpected_cfgs)]
const EFFECTS: bool = cfg!(feature = "effects");
#[allow(unexpected_cfgs)]
const WATCH: bool = cfg!(feature = "watch");
const EFFECT_ERROR: &str = "Effect unavailable. Select Original to continue.";
const WATCH_POLL: Duration = Duration::from_millis(50);
const WATCH_DEBOUNCE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    Original,
    Gray,
    Invert,
    Edges,
}

impl Effect {
    const ALL: [Self; 4] = [Self::Original, Self::Gray, Self::Invert, Self::Edges];

    fn key(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Gray => "gray",
            Self::Invert => "invert",
            Self::Edges => "edges",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::Gray => "Grayscale",
            Self::Invert => "Invert",
            Self::Edges => "Edges",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|effect| effect.key() == value)
    }
}

#[derive(Default)]
struct Options {
    png: Option<PathBuf>,
    remote_png: Option<String>,
    history: Option<PathBuf>,
    smoke: bool,
    smoke_effect: Option<Effect>,
    smoke_watch: bool,
    watch: Option<WatchSource>,
}

impl Options {
    fn parse() -> prebind::Result<Self> {
        let usage = || {
            input("usage: desk [--png FILE [--watch ALIAS] | --remote-png ALIAS] [--history DIRECTORY] [--smoke [--smoke-effect gray|invert|edges] [--smoke-watch]]")
        };
        let mut args = std::env::args_os().skip(1);
        let mut opts = Self::default();
        let mut watch_alias = None;
        while let Some(arg) = args.next() {
            if arg == "--smoke" && !opts.smoke {
                opts.smoke = true;
                continue;
            }
            if arg == "--smoke-watch" && !opts.smoke_watch {
                opts.smoke_watch = true;
                continue;
            }
            let value = args
                .next()
                .filter(|value| !value.is_empty() && !value.to_string_lossy().starts_with("--"))
                .ok_or_else(usage)?;
            match arg.to_str() {
                Some("--png") if opts.png.is_none() && opts.remote_png.is_none() => {
                    opts.png = Some(PathBuf::from(value));
                }
                Some("--history") if opts.history.is_none() => {
                    opts.history = Some(PathBuf::from(value))
                }
                Some("--smoke-effect") if opts.smoke_effect.is_none() => {
                    opts.smoke_effect = Some(
                        value
                            .to_str()
                            .and_then(Effect::parse)
                            .filter(|effect| *effect != Effect::Original)
                            .ok_or_else(usage)?,
                    );
                }
                Some("--watch") if watch_alias.is_none() => {
                    let alias = value.into_string().map_err(|_| usage())?;
                    if !valid_alias(&alias, 32) {
                        return Err(input("expected a lowercase Services watch alias"));
                    }
                    watch_alias = Some(alias);
                }
                Some("--remote-png") if opts.remote_png.is_none() && opts.png.is_none() => {
                    let alias = value.into_string().map_err(|_| usage())?;
                    if !valid_alias(&alias, 64) {
                        return Err(input("expected a lowercase Gateway policy alias"));
                    }
                    opts.remote_png = Some(alias);
                }
                _ => return Err(usage()),
            }
        }
        if opts.smoke_effect.is_some() && !(opts.smoke && EFFECTS) {
            return Err(input(
                "--smoke-effect requires --smoke and an effects-enabled Desk build",
            ));
        }
        if opts.smoke_watch && !(opts.smoke && watch_alias.is_some()) {
            return Err(input("--smoke-watch requires --watch and --smoke"));
        }
        if let Some(alias) = watch_alias {
            let path = opts
                .png
                .as_deref()
                .ok_or_else(|| input("--watch requires a local --png FILE"))?;
            if !WATCH {
                return Err(input("--watch requires a watch-enabled Desk build"));
            }
            opts.watch = Some(WatchSource::new(alias, path)?);
        }
        Ok(opts)
    }
}

fn valid_alias(value: &str, limit: usize) -> bool {
    value.len() <= limit
        && value.starts_with(|c: char| c.is_ascii_lowercase())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn input(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn is_link(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if info.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    info.file_type().is_symlink()
}

fn checked_metadata(path: &Path) -> prebind::Result<Metadata> {
    let normalized: PathBuf = path.components().collect();
    let info = fs::symlink_metadata(&normalized)?;
    if is_link(&info) {
        return Err(input("symlinks and reparse points are not supported"));
    }
    for part in normalized
        .ancestors()
        .skip(1)
        .filter(|part| !part.as_os_str().is_empty())
    {
        if is_link(&fs::symlink_metadata(part)?) {
            return Err(input("symlinks and reparse points are not supported"));
        }
    }
    Ok(info)
}

fn read_png(path: &Path) -> prebind::Result<Vec<u8>> {
    if !checked_metadata(path)?.is_file() {
        return Err(input("expected a regular PNG file"));
    }
    let file = File::open(path)?;
    let mut png = Vec::new();
    file.take((MAX_PNG + 1) as u64).read_to_end(&mut png)?;
    if png.len() > MAX_PNG {
        return Err(input("PNG input exceeds 160 KiB"));
    }
    Ok(png)
}

#[allow(unexpected_cfgs)]
struct WatchSource {
    #[cfg(feature = "watch")]
    alias: String,
    #[cfg(feature = "watch")]
    name: String,
    path: PathBuf,
    root: PathBuf,
}

impl WatchSource {
    #[allow(unexpected_cfgs)]
    fn new(alias: String, path: &Path) -> prebind::Result<Self> {
        let denied = || input("local PNG is not authorized by the watch directory policy");
        let root = std::env::var_os(format!(
            "PREBIND_SERVICES_WATCH_{}",
            alias.to_ascii_uppercase()
        ))
        .map(PathBuf::from)
        .filter(|root| root.is_absolute() && !has_parent_step(root))
        .ok_or_else(denied)?;
        if has_parent_step(path) {
            return Err(denied());
        }
        let path = std::path::absolute(path)?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| {
                name.len() <= 255
                    && !name.contains(['/', '\\'])
                    && !name.chars().any(char::is_control)
                    && (!cfg!(windows) || !name.contains(':'))
            })
            .ok_or_else(denied)?;
        if !checked_metadata(&root).is_ok_and(|meta| meta.is_dir())
            || !checked_metadata(&path).is_ok_and(|meta| meta.is_file())
        {
            return Err(denied());
        }
        let parent = path.parent().ok_or_else(denied)?;
        let root = root.canonicalize().map_err(|_| denied())?;
        if parent.canonicalize().map_err(|_| denied())? != root {
            return Err(denied());
        }
        #[cfg(not(feature = "watch"))]
        let _ = name;
        Ok(Self {
            #[cfg(feature = "watch")]
            alias,
            #[cfg(feature = "watch")]
            name: name.into(),
            path,
            root,
        })
    }

    fn read(&self) -> prebind::Result<Vec<u8>> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| input("invalid watch source"))?;
        if !checked_metadata(parent)?.is_dir() || parent.canonicalize()? != self.root {
            return Err(input("watch source directory changed"));
        }
        read_png(&self.path)
    }
}

fn has_parent_step(path: &Path) -> bool {
    path.components().any(|part| part == Component::ParentDir)
}

fn validate_png(source: &[u8]) -> prebind::Result<()> {
    image::with(|api| {
        image::Image::load(api, source.to_vec().into())
            .map_err(|error| {
                io::Error::new(ErrorKind::InvalidData, format!("invalid PNG: {error}"))
            })?
            .close()
    })
}

#[allow(unexpected_cfgs)]
fn fetch_png(alias: &str) -> prebind::Result<(Vec<u8>, u128)> {
    #[cfg(feature = "gateway")]
    {
        let started = Instant::now();
        let reply = gateway::with(|api| {
            api.http_request(
                alias.into(),
                "GET".into(),
                Default::default(),
                Vec::new().into(),
            )
        })?;
        let elapsed = started.elapsed().as_millis();
        if reply.status != 200 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("expected HTTP 200 from Gateway, got {}", reply.status),
            ));
        }
        if !reply
            .content_type
            .as_deref()
            .and_then(|value| value.split(';').next())
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("image/png"))
        {
            return Err(input("expected image/png from Gateway"));
        }
        if reply.body.len() > MAX_PNG {
            return Err(input("PNG input exceeds 160 KiB"));
        }
        if !reply.body.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(input("invalid PNG signature from Gateway"));
        }
        Ok((reply.body.into(), elapsed))
    }
    #[cfg(not(feature = "gateway"))]
    {
        let _ = alias;
        Err(input("--remote-png requires a Gateway-enabled Desk build"))
    }
}

fn database_path(history: Option<&Path>, png: Option<&Path>) -> prebind::Result<String> {
    let Some(directory) = history else {
        return Ok(":memory:".into());
    };
    if !checked_metadata(directory)?.is_dir() {
        return Err(input("history must be an existing directory"));
    }
    let path = directory.canonicalize()?.join(HISTORY_FILE);
    match fs::symlink_metadata(&path) {
        Ok(info) if info.is_file() && !is_link(&info) => {
            if let Some(png) = png {
                let same_path = png.canonicalize()? == path.canonicalize()?;
                #[cfg(unix)]
                let same_path = {
                    use std::os::unix::fs::MetadataExt;
                    let source = fs::symlink_metadata(png)?;
                    same_path || (source.dev(), source.ino()) == (info.dev(), info.ino())
                };
                if same_path {
                    return Err(input("PNG and history database must be different files"));
                }
            }
        }
        Ok(_) => return Err(input("history database must be a regular file or absent")),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| input("history requires an absolute UTF-8 path"))
}

struct Preview {
    width: u32,
    height: u32,
    bytes: usize,
    gzip: Option<usize>,
    fetch_ms: Option<u128>,
    base64: String,
}

fn preview(png: &[u8], gzip: Option<usize>) -> prebind::Result<Preview> {
    if !png.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR") || png.len() < 24 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "expected a PNG header",
        ));
    }
    Ok(Preview {
        width: u32::from_be_bytes(png[16..20].try_into().unwrap()),
        height: u32::from_be_bytes(png[20..24].try_into().unwrap()),
        bytes: png.len(),
        gzip,
        fetch_ms: None,
        base64: base64::with(|api| api.base64_encode_ref(png))?,
    })
}

fn resize(source: &[u8], preset: usize) -> prebind::Result<prebind::Bytes> {
    let (_, width, height) = SIZES[preset];
    image::with(|api| {
        let mut image = image::Image::load(api, source.to_vec().into())?;
        image.resize(width, height)?;
        let png = image.encode()?;
        image.close()?;
        Ok(png)
    })
}

#[allow(unexpected_cfgs)]
fn apply_effect(
    png: &[u8],
    preset: usize,
    effect: Effect,
    check_reference: bool,
) -> prebind::Result<prebind::Bytes> {
    #[cfg(feature = "effects")]
    {
        let (_, width, height) = SIZES[preset];
        let source = photo::with(|api| api.photo_png_rgba_ref(png))?;
        if source.len() != (width * height * 4) as usize {
            return Err(io::Error::other("unexpected resized RGBA length"));
        }
        let transformed = match effect {
            Effect::Gray => compute::with(|api| api.gpu_grayscale_ref(&source))?,
            Effect::Invert => compute::with(|api| api.gpu_invert_ref(&source))?,
            Effect::Edges => {
                let mask =
                    media::with(|api| api.media_opencv_canny_ref(&source, width, height, 20, 100))?;
                if mask.len() != (width * height) as usize
                    || !mask.iter().all(|&m| matches!(m, 0 | 255))
                {
                    return Err(io::Error::other("invalid OpenCV edge mask"));
                }
                let rgba = mask
                    .iter()
                    .zip(source.as_chunks::<4>().0)
                    .flat_map(|(&m, source)| [m, m, m, source[3]])
                    .collect::<Vec<_>>();
                rgba.into()
            }
            Effect::Original => return Err(input("expected a proof effect")),
        };
        let encoded = media::with(|api| api.media_rgba_to_png_ref(&transformed, width, height))?;
        let decoded = photo::with(|api| api.photo_png_rgba_ref(&encoded))?;
        if decoded != transformed {
            return Err(io::Error::other("transformed PNG pixel round trip differs"));
        }
        if check_reference && effect == Effect::Edges {
            let mut mask_hex = String::with_capacity(decoded.len() / 2);
            for (&[r, g, b, a], source) in decoded
                .as_chunks::<4>()
                .0
                .iter()
                .zip(source.as_chunks::<4>().0)
            {
                if !matches!(r, 0 | 255) || r != g || r != b || a != source[3] {
                    return Err(io::Error::other(
                        "edge PNG pixels are not a binary mask with source alpha",
                    ));
                }
                write!(mask_hex, "{r:02x}").unwrap();
            }
            println!("edge_mask_hex={mask_hex}");
        } else if check_reference {
            let mut expected = source;
            for pixel in expected.0.as_chunks_mut::<4>().0 {
                match effect {
                    Effect::Gray => {
                        let gray = (77 * u32::from(pixel[0])
                            + 150 * u32::from(pixel[1])
                            + 29 * u32::from(pixel[2])
                            + 128)
                            >> 8;
                        pixel[..3].fill(gray as u8);
                    }
                    Effect::Invert => pixel[..3].iter_mut().for_each(|value| *value ^= 0xff),
                    Effect::Original | Effect::Edges => return Err(input("expected a GPU effect")),
                }
            }
            if decoded != expected {
                return Err(io::Error::other(
                    "GPU pixels differ from the RGB and alpha reference",
                ));
            }
        }
        Ok(encoded)
    }
    #[cfg(not(feature = "effects"))]
    {
        let _ = (png, preset, effect, check_reference);
        Err(input("effects are not enabled"))
    }
}

fn record(png: prebind::Bytes, preset: usize, db: &sqlite::DatabaseId) -> prebind::Result<Preview> {
    let (_, width, height) = SIZES[preset];
    let gzip = pipeline::with(|api| {
        let gzip = api.pipeline_bytes(png.clone(), vec![pipeline::ByteStep::Gzip])?;
        let decoded = api.pipeline_bytes(gzip.clone(), vec![pipeline::ByteStep::Gunzip])?;
        if decoded != png {
            return Err(io::Error::other("PNG gzip round trip differs"));
        }
        Ok(gzip)
    })?;
    if localnet::with(|api| api.http_local_echo_ref(&gzip))? != gzip {
        return Err(io::Error::other("loopback reply differs"));
    }
    let next = preview(&png, Some(gzip.len()))?;
    if (next.width, next.height) != (width, height) {
        return Err(io::Error::other("unexpected resized PNG dimensions"));
    }
    let count = sqlite::with(|api| {
        api.db_execute(
            db.clone(),
            "INSERT INTO prebind_desk_history_v1(preset, width, height, png, gzip) VALUES (?, ?, ?, ?, ?)".into(),
            [
                preset as i64,
                i64::from(width),
                i64::from(height),
                png.len() as i64,
                gzip.len() as i64,
            ]
            .into_iter()
            .map(sqlite::Cell::Integer)
            .collect(),
        )
    })?;
    if count != 1 {
        return Err(io::Error::other("expected one history insertion"));
    }
    Ok(next)
}

fn history(db: &sqlite::DatabaseId) -> prebind::Result<Vec<[i64; 6]>> {
    sqlite::with(|api| api.db_query(
        db.clone(),
        "SELECT id, preset, width, height, png, gzip FROM prebind_desk_history_v1 ORDER BY id DESC LIMIT ?".into(),
        vec![sqlite::Cell::Integer(6)],
        6,
    ))?.into_iter().map(|row| {
        let [sqlite::Cell::Integer(id), sqlite::Cell::Integer(preset), sqlite::Cell::Integer(w), sqlite::Cell::Integer(h), sqlite::Cell::Integer(png), sqlite::Cell::Integer(gzip)] = row.as_slice()
        else { return Err(io::Error::other("invalid history row")); };
        Ok([*id, *preset, *w, *h, *png, *gzip])
    }).collect()
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum WatchStatus {
    #[default]
    Off,
    Watching,
    Invalid,
    Stopped,
}

impl WatchStatus {
    fn message(self) -> &'static str {
        match self {
            Self::Off => "",
            Self::Watching => "Watching local PNG for changes.",
            Self::Invalid => "Replacement PNG unavailable or invalid. Keeping the last good image.",
            Self::Stopped => "File watcher stopped. Manual resize is still available.",
        }
    }

    fn enabled(self) -> bool {
        matches!(self, Self::Watching | Self::Invalid)
    }
}

#[derive(Default)]
struct PageState {
    active: Option<(usize, Effect)>,
    effect_failed: bool,
    watch: WatchStatus,
    reloaded: bool,
}

fn page(
    opts: &Options,
    original: &Preview,
    current: &Preview,
    history: &[[i64; 6]],
    state: &PageState,
) -> String {
    let active = state.active;
    let (preset, effect) = active.unwrap_or((1, Effect::Original));
    let mut controls = String::new();
    for (i, (label, w, h)) in SIZES.iter().enumerate() {
        write!(controls, r#"<button type="button" id="size-{i}" data-size="{i}" aria-pressed="{}" aria-keyshortcuts="{}"><span>{label}</span><small>{w} × {h} · {}</small></button>"#, active.is_some() && preset == i, i+1, i+1).unwrap();
    }
    let mut effects = String::new();
    if EFFECTS {
        effects.push_str(
            r#"<fieldset><legend class="meta">PROOF EFFECT</legend><div class="controls effects">"#,
        );
        for choice in Effect::ALL {
            write!(
                effects,
                r#"<button type="button" data-effect="{}" aria-pressed="{}">{}</button>"#,
                choice.key(),
                choice == effect,
                choice.label()
            )
            .unwrap();
        }
        effects.push_str("</div></fieldset>");
    }
    let mut rows = String::new();
    for [id, preset, w, h, png, gzip] in history {
        let label = usize::try_from(*preset)
            .ok()
            .and_then(|i| SIZES.get(i))
            .map_or("Unknown", |s| s.0);
        write!(rows, "<tr><th scope=\"row\">{label} <small>#{id:02}</small></th><td>{w} × {h}</td><td>{png} / {gzip}</td></tr>").unwrap();
    }
    if rows.is_empty() {
        rows.push_str("<tr><td colspan=\"3\">Choose a size to start a history.</td></tr>");
    }
    let (source_w, source_h, source_bytes) = (original.width, original.height, original.bytes);
    let (w, h, bytes, pixels) = (
        current.width,
        current.height,
        current.bytes,
        &current.base64,
    );
    let gzip = current
        .gzip
        .map_or_else(|| "—".into(), |bytes| format!("{bytes} B"));
    let status = if state.effect_failed {
        EFFECT_ERROR
    } else if effect == Effect::Edges {
        "OpenCV edges applied; PNG and round trips verified"
    } else if effect != Effect::Original {
        "GPU effect applied; PNG and round trips verified"
    } else if active.is_some() {
        "Round trips verified"
    } else {
        "Original PNG"
    };
    let source_name = if original.fetch_ms.is_some() {
        "Gateway PNG"
    } else if opts.png.is_some() {
        "Local PNG"
    } else {
        "sample.png"
    };
    let (fetch, footer) = original.fetch_ms.map_or_else(
        || {
            (
                String::new(),
                "LOCAL SESSION &nbsp;·&nbsp; NO EXTERNAL REQUESTS",
            )
        },
        |ms| {
            (
                format!("<dt>Gateway fetch</dt><dd>{ms} ms · {source_bytes} B</dd>"),
                "GATEWAY SOURCE &nbsp;·&nbsp; WEBVIEW STAYS LOCAL",
            )
        },
    );
    let history_name = if opts.history.is_some() {
        "Saved history"
    } else {
        "Session history"
    };
    let history_note = if EFFECTS {
        r#"<p class="meta">SIZE AND BYTE COUNTS ONLY · NO EFFECT LABELS</p>"#
    } else {
        ""
    };
    let proof = effect.label();
    let mode = effect.key();
    let smoke = opts.smoke
        && active.is_none()
        && !state.effect_failed
        && (!opts.smoke_watch || state.reloaded && state.watch == WatchStatus::Watching);
    let smoke_effect = opts.smoke_effect.map_or("", Effect::key);
    let watching = if state.watch == WatchStatus::Off {
        String::new()
    } else {
        format!(
            r#"<p class="status" role="status">{}</p>"#,
            state.watch.message()
        )
    };
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Prebind Desk</title><style>{STYLE}</style></head>
<body data-smoke="{smoke}" data-smoke-effect="{smoke_effect}" data-preset="{preset}" data-mode="{mode}"><header><span>PREBIND DESK</span><span class="meta">CONTACT SHEET &nbsp;/&nbsp; 01</span></header>
<main><p class="meta accent">FIELD NOTES / IMAGE TOOLS</p><h1>PNG Inspector<span>.</span></h1>
<p class="intro">One PNG, three print sizes. Follow the proof from pixels to bytes.</p>
<div class="layout"><section aria-label="Current image"><div class="frame"><div class="stage"><img src="data:image/png;base64,{pixels}" alt="PNG under inspection, {w} by {h} pixels"></div><div class="caption"><strong>{source_name}</strong><span class="meta">{w} × {h} PX</span></div></div>
<fieldset><legend class="meta">CHOOSE A PROOF SIZE</legend><div class="controls">{controls}</div></fieldset>{effects}</section>
<aside><section><p class="meta accent">01 / DETAILS</p><h2>Image record</h2><dl><dt>Original PNG</dt><dd>{source_w} × {source_h} · {source_bytes} B</dd>{fetch}<dt>Current PNG · {proof}</dt><dd>{bytes} B</dd><dt>Gzip</dt><dd>{gzip}</dd></dl><p class="status" role="status">{status}</p>{watching}</section>
<section><p class="meta accent">02 / SQLITE</p><h2>{history_name}</h2>{history_note}<table><thead><tr><th>Size</th><th>Pixels</th><th>PNG / gzip B</th></tr></thead><tbody>{rows}</tbody></table></section></aside></div>
<footer class="meta"><span>{footer}</span><span id="connection">CONNECTING…</span></footer></main><script>{BRIDGE}</script></body></html>"#
    )
}

const STYLE: &str = r#"
:root{color-scheme:light;--paper:#f8f2e5;--ink:#203e31;--muted:#536256;--rule:#d6ccba;--amber:#a04c21;background:var(--paper);color:var(--ink);font:15px system-ui,sans-serif}
*{box-sizing:border-box}body{margin:0}header,footer{display:flex;justify-content:space-between;gap:1rem;padding:12px 0;border-bottom:1px solid var(--rule)}header{padding-inline:clamp(20px,5vw,64px);font-weight:850;letter-spacing:.12em}main{max-width:1250px;margin:auto;padding:24px clamp(20px,5vw,64px)}h1,h2{font-family:Georgia,serif;letter-spacing:-.045em;font-weight:500}h1{font-size:clamp(48px,8vw,90px);line-height:1;margin:4px 0 8px}h1 span,.accent{color:var(--amber)}h2{font-size:28px;margin:6px 0 14px}.intro{margin:0 0 24px;color:var(--muted)}.meta,small,dd,td{font:11px ui-monospace,monospace;letter-spacing:.05em}.layout{display:grid;grid-template-columns:minmax(0,1.65fr) minmax(0,1fr);gap:26px}.frame{background:#fffaf0;border:1px solid var(--rule);padding:12px}.stage{display:grid;place-items:center;min-height:265px;overflow:hidden;background:repeating-conic-gradient(#e7ddc8 0% 25%,#f0e8d7 0% 50%) 50% / 24px 24px}.stage img{width:min(78%,385px);max-height:245px;object-fit:contain;image-rendering:pixelated}.caption{display:flex;justify-content:space-between;padding:10px 2px 0}.layout aside section{border-top:1px solid var(--rule);padding:8px 0 12px}.layout aside .meta{margin:7px 0 0}dl{display:grid;grid-template-columns:auto 1fr;gap:9px 12px}dd{margin:0;text-align:right}dt{color:var(--muted)}table{border-collapse:collapse;width:100%;text-align:left;font-size:12px}th,td{padding:7px 2px;border-bottom:1px solid var(--rule)}small{color:var(--muted)}.status{padding:7px 9px;background:#e8ecdc;border-left:3px solid var(--ink);font-size:13px}fieldset{border:0;padding:0;margin:16px 0 0}legend{padding:0 0 7px}.controls{display:flex;gap:7px}.controls button{flex:1;display:grid;gap:3px;text-align:left;padding:8px 10px;background:#fffaf0;color:var(--ink);border:1px solid var(--rule);font:inherit;cursor:pointer}.controls button[aria-pressed=true]{background:#ebddbc;border-color:var(--amber)}.controls button:hover,.controls button:focus-visible{outline:2px solid var(--amber);outline-offset:1px}footer{margin-top:19px;border-top:1px solid var(--rule);border-bottom:none;color:var(--muted)}
@media(max-width:690px){.layout{grid-template-columns:1fr}.stage{min-height:200px}footer{flex-wrap:wrap}}
.controls.effects{display:grid;grid-template-columns:repeat(4,minmax(0,1fr))}.controls.effects button{text-align:center;min-width:0;overflow-wrap:anywhere}.controls.effects button[aria-pressed=true],.controls.effects button:focus-visible{position:relative;z-index:1}
@media(max-width:420px){.controls.effects{grid-template-columns:repeat(2,minmax(0,1fr))}}
"#;

const BRIDGE: &str = r#"
const buttons = [...document.querySelectorAll('button[data-size]')];
const effects = [...document.querySelectorAll('button[data-effect]')];
function resize(size, mode) {
  const revision = document.querySelector('meta[name=prebind-revision]')?.content;
  if (revision && ['0','1','2'].includes(size) && ['original','gray','invert','edges'].includes(mode))
    window.ipc.postMessage(`action:${revision}:resize:${size}-${mode}`);
}
for (const button of buttons) button.addEventListener('click', () => resize(button.dataset.size, document.body.dataset.mode));
for (const button of effects) button.addEventListener('click', () => resize(document.body.dataset.preset, button.dataset.effect));
document.addEventListener('keydown', (event) => {
  if (!event.ctrlKey && !event.altKey && !event.metaKey && ['1','2','3'].includes(event.key)) {
    event.preventDefault();
    buttons[Number(event.key) - 1].click();
  }
});
window.linkConsole = { connected() {
  document.getElementById('connection').textContent = 'PINNED IPC CONNECTED';
  document.querySelector('button[aria-pressed=true]')?.focus();
  if (document.body.dataset.smoke === 'true') {
    const button = document.body.dataset.smokeEffect
      ? effects.find(button => button.dataset.effect === document.body.dataset.smokeEffect)
      : buttons[1];
    setTimeout(() => button?.click(), 100);
  }
}};
"#;

fn selection(value: &str) -> Option<(usize, Effect)> {
    let (preset, mode) = value.split_once('-')?;
    let preset = match preset {
        "0" => 0,
        "1" => 1,
        "2" => 2,
        _ => return None,
    };
    let effect = Effect::parse(mode)?;
    (EFFECTS || effect == Effect::Original).then_some((preset, effect))
}

fn render(
    view: &mut webview::DesktopClient,
    id: &webview::WindowId,
    revision: &mut u64,
    html: String,
) -> prebind::Result<()> {
    *revision = revision
        .checked_add(1)
        .ok_or_else(|| io::Error::other("WebView revision overflow"))?;
    if view.render(id.clone(), html, *revision)?.revision != *revision {
        return Err(io::Error::other("incorrect WebView revision"));
    }
    Ok(())
}

fn watch_smoke(event: &str, revision: u64, image: &Preview) {
    println!(
        "desk-watch {event} pid={} revision={revision} width={} height={}",
        std::process::id(),
        image.width,
        image.height
    );
}

fn inspect(
    db: &sqlite::DatabaseId,
    opts: &Options,
    mut source: Vec<u8>,
    mut original: Preview,
    poll: &mut dyn FnMut() -> prebind::Result<bool>,
) -> prebind::Result<()> {
    let mut rows = history(db)?;
    let initial_history = rows.clone();
    let smoke = opts.smoke;
    let mut current = None;
    let mut state = PageState {
        watch: if opts.watch.is_some() {
            WatchStatus::Watching
        } else {
            WatchStatus::Off
        },
        ..Default::default()
    };
    let mut view = webview::connect_with_timeout(std::time::Duration::from_secs(20))?;
    let id = view.open(webview::WindowOptions {
        title: "Prebind Desk — PNG Inspector".into(),
        width: 1080,
        height: 760,
    })?;
    let result = (|| {
        let mut revision = 0;
        render(
            &mut view,
            &id,
            &mut revision,
            page(opts, &original, &original, &rows, &state),
        )?;
        if opts.smoke_watch {
            watch_smoke("ready", revision, &original);
        }
        let mut next_poll = Instant::now();
        let mut pending = None;
        let deadline = Instant::now() + Duration::from_secs(if opts.smoke_watch { 20 } else { 8 });
        loop {
            if view.status(id.clone())?.closed {
                return if smoke {
                    Err(io::Error::other("window closed before smoke completed"))
                } else {
                    Ok(None)
                };
            }
            if smoke && Instant::now() >= deadline {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    if opts.smoke_watch && !state.reloaded {
                        "valid watch replacement did not arrive"
                    } else {
                        "resize action did not arrive"
                    },
                ));
            }
            let mut watch_update = None;
            if state.watch.enabled() && Instant::now() >= next_poll {
                match poll() {
                    Ok(true) => pending = Some(Instant::now() + WATCH_DEBOUNCE),
                    Ok(false) => {}
                    Err(_) => {
                        state.watch = WatchStatus::Stopped;
                        pending = None;
                        watch_update = Some("stopped");
                    }
                }
                next_poll = Instant::now() + WATCH_POLL;
            }
            if pending.is_some_and(|when| Instant::now() >= when) {
                pending = None;
                let watch = opts.watch.as_ref().expect("active file watch");
                let replacement = (|| {
                    let bytes = watch.read()?;
                    if bytes == source {
                        return Ok::<_, io::Error>(None);
                    }
                    validate_png(&bytes)?;
                    let next = preview(&bytes, None)?;
                    Ok(Some((bytes, next)))
                })();
                match replacement {
                    Ok(Some((bytes, next))) => {
                        source = bytes;
                        original = next;
                        current = None;
                        state.active = None;
                        state.effect_failed = false;
                        state.watch = WatchStatus::Watching;
                        state.reloaded = true;
                        watch_update = Some("reloaded");
                    }
                    Ok(None) if state.watch == WatchStatus::Invalid => {
                        state.watch = WatchStatus::Watching;
                        watch_update = Some("restored");
                    }
                    Err(_) if state.watch != WatchStatus::Invalid => {
                        state.watch = WatchStatus::Invalid;
                        watch_update = Some("invalid");
                    }
                    _ => {}
                }
            }
            if let Some(update) = watch_update {
                render(
                    &mut view,
                    &id,
                    &mut revision,
                    page(
                        opts,
                        &original,
                        current.as_ref().unwrap_or(&original),
                        &rows,
                        &state,
                    ),
                )?;
                if opts.smoke_watch {
                    watch_smoke(update, revision, &original);
                    if state.watch == WatchStatus::Stopped {
                        return Err(io::Error::other("file watcher stopped during smoke"));
                    }
                }
            }
            if let Some(action) = view.poll_action(id.clone())? {
                if action.revision != revision
                    || action.name != "resize"
                    || opts.smoke_watch && !state.reloaded
                {
                    continue;
                }
                let Some((preset, effect)) = selection(&action.value) else {
                    continue;
                };
                if smoke && (preset != 1 || effect != opts.smoke_effect.unwrap_or(Effect::Original))
                {
                    return Err(io::Error::other("unexpected Desk smoke selection"));
                }
                let png = resize(&source, preset)?;
                let filtered = if effect == Effect::Original {
                    Ok(png)
                } else {
                    apply_effect(&png, preset, effect, smoke)
                };
                state.effect_failed = filtered.is_err();
                if let Ok(png) = filtered {
                    current = Some(record(png, preset, db)?);
                    state.active = Some((preset, effect));
                    rows = history(db)?;
                }
                render(
                    &mut view,
                    &id,
                    &mut revision,
                    page(
                        opts,
                        &original,
                        current.as_ref().unwrap_or(&original),
                        &rows,
                        &state,
                    ),
                )?;
                if smoke {
                    if state.effect_failed {
                        return Err(io::Error::other(EFFECT_ERROR));
                    }
                    let next = current
                        .as_ref()
                        .ok_or_else(|| io::Error::other("missing smoke proof"))?;
                    let latest = rows
                        .first()
                        .ok_or_else(|| io::Error::other("missing smoke history row"))?;
                    if initial_history
                        .first()
                        .is_some_and(|old| latest[0] <= old[0])
                        || latest[1..]
                            != [
                                1,
                                96,
                                72,
                                next.bytes as i64,
                                next.gzip.unwrap_or_default() as i64,
                            ]
                        || rows.len() != (initial_history.len() + 1).min(6)
                        || (next.width, next.height) != (96, 72)
                    {
                        return Err(io::Error::other(
                            "smoke dimensions or SQLite history differ",
                        ));
                    }
                    return Ok(Some(rows.len()));
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    })();
    match result {
        Ok(None) => Ok(()),
        Ok(Some(count)) => {
            view.close(id)?;
            if let Some(ms) = original.fetch_ms {
                println!("fetch_ms={ms} fetch_bytes={}", original.bytes);
            }
            if let Some(effect) = opts.smoke_effect {
                println!("effect={} exact_rgba_verified=true", effect.key());
            }
            println!(
                "Prebind Desk smoke passed: WebView resize, 96x72 PNG, gzip, loopback, SQLite history; history_before={} history_after={count}",
                initial_history.len()
            );
            Ok(())
        }
        Err(error) => {
            let _ = view.close(id);
            Err(error)
        }
    }
}

fn run(opts: &Options, poll: &mut dyn FnMut() -> prebind::Result<bool>) -> prebind::Result<()> {
    let (source, fetch_ms) = if let Some(watch) = &opts.watch {
        (watch.read()?, None)
    } else if let Some(path) = &opts.png {
        (read_png(path)?, None)
    } else if let Some(alias) = &opts.remote_png {
        let (png, elapsed) = fetch_png(alias)?;
        (png, Some(elapsed))
    } else {
        (SOURCE.to_vec(), None)
    };
    validate_png(&source)?;
    let mut original = preview(&source, None)?;
    original.fetch_ms = fetch_ms;
    let path = database_path(opts.history.as_deref(), opts.png.as_deref())?;
    let db = sqlite::with(|api| api.db_open(path))?;
    let result = (|| {
        sqlite::with(|api| {
            api.db_execute(db.clone(), "CREATE TABLE IF NOT EXISTS prebind_desk_history_v1(id INTEGER PRIMARY KEY, preset INTEGER NOT NULL, width INTEGER NOT NULL, height INTEGER NOT NULL, png INTEGER NOT NULL, gzip INTEGER NOT NULL)".into(), vec![])
        })?;
        inspect(&db, opts, source, original, poll)
    })();
    let closed = sqlite::with(|api| api.db_close(db));
    result.and(closed)
}

#[allow(unexpected_cfgs)]
fn run_watched(opts: &Options, source: &WatchSource) -> prebind::Result<()> {
    #[cfg(feature = "watch")]
    {
        let mut client = notify::connect()?;
        let mut watch = notify::DirectoryWatch::open(&mut client, source.alias.clone())?;
        let mut stopped = false;
        let result = run(opts, &mut || {
            let mut changed = false;
            for _ in 0..64 {
                match watch.poll() {
                    Ok(Some(event)) => {
                        changed |= event.name == source.name || event.kind == "rescan"
                    }
                    Ok(None) => break,
                    Err(error) => {
                        stopped = true;
                        return Err(error);
                    }
                }
            }
            Ok(changed)
        });
        let closed = watch.close();
        if stopped {
            result
        } else {
            result.and(closed)
        }
    }
    #[cfg(not(feature = "watch"))]
    {
        let _ = (opts, source);
        Err(input("--watch requires a watch-enabled Desk build"))
    }
}

fn main() -> prebind::Result<()> {
    let opts = Options::parse()?;
    if let Some(source) = &opts.watch {
        run_watched(&opts, source)
    } else {
        run(&opts, &mut || Ok(false))
    }
}
