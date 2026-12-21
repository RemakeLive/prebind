#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

include!("../.link/modules.rs");

const SOURCE: &[u8] = include_bytes!("sample.png");
const MAX_PNG: usize = 160 * 1024;
const HISTORY_FILE: &str = "link-desk-v1.sqlite3";
const SIZES: [(&str, u32, u32); 3] = [("Small", 16, 12), ("Medium", 96, 72), ("Large", 192, 144)];

#[derive(Default)]
struct Options {
    png: Option<PathBuf>,
    remote_png: Option<String>,
    history: Option<PathBuf>,
    smoke: bool,
}

impl Options {
    fn parse() -> link::Result<Self> {
        let usage = || {
            input("usage: desk [--png FILE | --remote-png ALIAS] [--history DIRECTORY] [--smoke]")
        };
        let mut args = std::env::args_os().skip(1);
        let mut opts = Self::default();
        while let Some(arg) = args.next() {
            if arg == "--smoke" && !opts.smoke {
                opts.smoke = true;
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
                Some("--remote-png") if opts.remote_png.is_none() && opts.png.is_none() => {
                    let alias = value.into_string().map_err(|_| usage())?;
                    if alias.len() > 64
                        || !alias.starts_with(|c: char| c.is_ascii_lowercase())
                        || !alias
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    {
                        return Err(input("expected a lowercase Gateway policy alias"));
                    }
                    opts.remote_png = Some(alias);
                }
                _ => return Err(usage()),
            }
        }
        Ok(opts)
    }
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

fn checked_metadata(path: &Path) -> link::Result<Metadata> {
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

fn read_png(path: &Path) -> link::Result<Vec<u8>> {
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
fn fetch_png(alias: &str) -> link::Result<(Vec<u8>, u128)> {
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

fn database_path(history: Option<&Path>, png: Option<&Path>) -> link::Result<String> {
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

fn preview(png: &[u8], gzip: Option<usize>) -> link::Result<Preview> {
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

fn resize(source: &[u8], preset: usize, db: &sqlite::DatabaseId) -> link::Result<Preview> {
    let (_, width, height) = SIZES[preset];
    let png = image::with(|api| {
        let mut image = image::Image::load(api, source.to_vec().into())?;
        image.resize(width, height)?;
        let png = image.encode()?;
        image.close()?;
        Ok(png)
    })?;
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
            "INSERT INTO link_desk_history_v1(preset, width, height, png, gzip) VALUES (?, ?, ?, ?, ?)".into(),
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

fn history(db: &sqlite::DatabaseId) -> link::Result<Vec<[i64; 6]>> {
    sqlite::with(|api| api.db_query(
        db.clone(),
        "SELECT id, preset, width, height, png, gzip FROM link_desk_history_v1 ORDER BY id DESC LIMIT ?".into(),
        vec![sqlite::Cell::Integer(6)],
        6,
    ))?.into_iter().map(|row| {
        let [sqlite::Cell::Integer(id), sqlite::Cell::Integer(preset), sqlite::Cell::Integer(w), sqlite::Cell::Integer(h), sqlite::Cell::Integer(png), sqlite::Cell::Integer(gzip)] = row.as_slice()
        else { return Err(io::Error::other("invalid history row")); };
        Ok([*id, *preset, *w, *h, *png, *gzip])
    }).collect()
}

fn page(
    opts: &Options,
    original: &Preview,
    current: &Preview,
    history: &[[i64; 6]],
    active: Option<usize>,
    smoke: bool,
) -> String {
    let mut controls = String::new();
    for (i, (label, w, h)) in SIZES.iter().enumerate() {
        write!(controls, r#"<button type="button" id="size-{i}" data-size="{i}" aria-pressed="{}" aria-keyshortcuts="{}"><span>{label}</span><small>{w} × {h} · {}</small></button>"#, active == Some(i), i+1, i+1).unwrap();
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
    let status = if active.is_some() {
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
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Link Desk</title><style>{STYLE}</style></head>
<body data-smoke="{smoke}"><header><span>LINK DESK</span><span class="meta">CONTACT SHEET &nbsp;/&nbsp; 01</span></header>
<main><p class="meta accent">FIELD NOTES / IMAGE TOOLS</p><h1>PNG Inspector<span>.</span></h1>
<p class="intro">One PNG, three print sizes. Follow the proof from pixels to bytes.</p>
<div class="layout"><section aria-label="Current image"><div class="frame"><div class="stage"><img src="data:image/png;base64,{pixels}" alt="PNG under inspection, {w} by {h} pixels"></div><div class="caption"><strong>{source_name}</strong><span class="meta">{w} × {h} PX</span></div></div>
<fieldset><legend class="meta">CHOOSE A PROOF SIZE</legend><div class="controls">{controls}</div></fieldset></section>
<aside><section><p class="meta accent">01 / DETAILS</p><h2>Image record</h2><dl><dt>Original PNG</dt><dd>{source_w} × {source_h} · {source_bytes} B</dd>{fetch}<dt>Current PNG</dt><dd>{bytes} B</dd><dt>Gzip</dt><dd>{gzip}</dd></dl><p class="status" role="status">{status}</p></section>
<section><p class="meta accent">02 / SQLITE</p><h2>{history_name}</h2><table><thead><tr><th>Size</th><th>Pixels</th><th>PNG / gzip B</th></tr></thead><tbody>{rows}</tbody></table></section></aside></div>
<footer class="meta"><span>{footer}</span><span id="connection">CONNECTING…</span></footer></main><script>{BRIDGE}</script></body></html>"#
    )
}

const STYLE: &str = r#"
:root{color-scheme:light;--paper:#f8f2e5;--ink:#203e31;--muted:#536256;--rule:#d6ccba;--amber:#a04c21;background:var(--paper);color:var(--ink);font:15px system-ui,sans-serif}
*{box-sizing:border-box}body{margin:0}header,footer{display:flex;justify-content:space-between;gap:1rem;padding:12px 0;border-bottom:1px solid var(--rule)}header{padding-inline:clamp(20px,5vw,64px);font-weight:850;letter-spacing:.12em}main{max-width:1250px;margin:auto;padding:24px clamp(20px,5vw,64px)}h1,h2{font-family:Georgia,serif;letter-spacing:-.045em;font-weight:500}h1{font-size:clamp(48px,8vw,90px);line-height:1;margin:4px 0 8px}h1 span,.accent{color:var(--amber)}h2{font-size:28px;margin:6px 0 14px}.intro{margin:0 0 24px;color:var(--muted)}.meta,small,dd,td{font:11px ui-monospace,monospace;letter-spacing:.05em}.layout{display:grid;grid-template-columns:minmax(0,1.65fr) minmax(0,1fr);gap:26px}.frame{background:#fffaf0;border:1px solid var(--rule);padding:12px}.stage{display:grid;place-items:center;min-height:265px;overflow:hidden;background:repeating-conic-gradient(#e7ddc8 0% 25%,#f0e8d7 0% 50%) 50% / 24px 24px}.stage img{width:min(78%,385px);max-height:245px;object-fit:contain;image-rendering:pixelated}.caption{display:flex;justify-content:space-between;padding:10px 2px 0}.layout aside section{border-top:1px solid var(--rule);padding:8px 0 12px}.layout aside .meta{margin:7px 0 0}dl{display:grid;grid-template-columns:auto 1fr;gap:9px 12px}dd{margin:0;text-align:right}dt{color:var(--muted)}table{border-collapse:collapse;width:100%;text-align:left;font-size:12px}th,td{padding:7px 2px;border-bottom:1px solid var(--rule)}small{color:var(--muted)}.status{padding:7px 9px;background:#e8ecdc;border-left:3px solid var(--ink);font-size:13px}fieldset{border:0;padding:0;margin:16px 0 0}legend{padding:0 0 7px}.controls{display:flex;gap:7px}.controls button{flex:1;display:grid;gap:3px;text-align:left;padding:8px 10px;background:#fffaf0;color:var(--ink);border:1px solid var(--rule);font:inherit;cursor:pointer}.controls button[aria-pressed=true]{background:#ebddbc;border-color:var(--amber)}.controls button:hover,.controls button:focus-visible{outline:2px solid var(--amber);outline-offset:1px}footer{margin-top:19px;border-top:1px solid var(--rule);border-bottom:none;color:var(--muted)}
@media(max-width:690px){.layout{grid-template-columns:1fr}.stage{min-height:200px}footer{flex-wrap:wrap}}
"#;

const BRIDGE: &str = r#"
const buttons = [...document.querySelectorAll('button[data-size]')];
for (const button of buttons) button.addEventListener('click', () => {
  const revision = document.querySelector('meta[name=link-revision]')?.content;
  if (revision) window.ipc.postMessage(`action:${revision}:resize:${button.dataset.size}`);
});
document.addEventListener('keydown', (event) => {
  if (!event.ctrlKey && !event.altKey && !event.metaKey && ['1','2','3'].includes(event.key)) {
    event.preventDefault();
    buttons[Number(event.key) - 1].click();
  }
});
window.linkConsole = { connected() {
  document.getElementById('connection').textContent = 'PINNED IPC CONNECTED';
  document.querySelector('button[aria-pressed=true]')?.focus();
  if (document.body.dataset.smoke === 'true') setTimeout(() => buttons[1].click(), 100);
}};
"#;

fn inspect(
    db: &sqlite::DatabaseId,
    opts: &Options,
    source: &[u8],
    original: &Preview,
) -> link::Result<()> {
    let initial_history = history(db)?;
    let smoke = opts.smoke;
    let mut view = webview::connect()?;
    let id = view.open(webview::WindowOptions {
        title: "Link Desk — PNG Inspector".into(),
        width: 1080,
        height: 760,
    })?;
    let result = (|| {
        let mut revision = 1u64;
        if view
            .render(
                id.clone(),
                page(opts, original, original, &initial_history, None, smoke),
                revision,
            )?
            .revision
            != revision
        {
            return Err(io::Error::other("incorrect initial WebView revision"));
        }
        let deadline = Instant::now() + Duration::from_secs(8);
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
                    "resize action did not arrive",
                ));
            }
            if let Some(action) = view.poll_action(id.clone())? {
                let preset = match (
                    action.revision == revision,
                    action.name.as_str(),
                    action.value.as_str(),
                ) {
                    (true, "resize", "0") => 0,
                    (true, "resize", "1") => 1,
                    (true, "resize", "2") => 2,
                    _ => continue,
                };
                let next = resize(source, preset, db)?;
                let history = history(db)?;
                revision = revision
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("WebView revision overflow"))?;
                if view
                    .render(
                        id.clone(),
                        page(opts, original, &next, &history, Some(preset), false),
                        revision,
                    )?
                    .revision
                    != revision
                {
                    return Err(io::Error::other("incorrect updated WebView revision"));
                }
                if smoke {
                    let latest = history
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
                        || history.len() != (initial_history.len() + 1).min(6)
                        || (next.width, next.height) != (96, 72)
                    {
                        return Err(io::Error::other(
                            "smoke dimensions or SQLite history differ",
                        ));
                    }
                    return Ok(Some(history.len()));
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
            println!(
                "Link Desk smoke passed: WebView resize, 96x72 PNG, gzip, loopback, SQLite history; history_before={} history_after={count}",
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

fn main() -> link::Result<()> {
    let opts = Options::parse()?;
    let local = opts.png.as_deref().map(read_png).transpose()?;
    let remote = opts.remote_png.as_deref().map(fetch_png).transpose()?;
    let source = remote
        .as_ref()
        .map(|(png, _)| png.as_slice())
        .or(local.as_deref())
        .unwrap_or(SOURCE);
    image::with(|api| {
        image::Image::load(api, source.to_vec().into())
            .map_err(|error| {
                io::Error::new(ErrorKind::InvalidData, format!("invalid PNG: {error}"))
            })?
            .close()
    })?;
    let mut original = preview(source, None)?;
    original.fetch_ms = remote.as_ref().map(|(_, ms)| *ms);
    let path = database_path(opts.history.as_deref(), opts.png.as_deref())?;
    let db = sqlite::with(|api| api.db_open(path))?;
    let result = (|| {
        sqlite::with(|api| {
            api.db_execute(db.clone(), "CREATE TABLE IF NOT EXISTS link_desk_history_v1(id INTEGER PRIMARY KEY, preset INTEGER NOT NULL, width INTEGER NOT NULL, height INTEGER NOT NULL, png INTEGER NOT NULL, gzip INTEGER NOT NULL)".into(), vec![])
        })?;
        inspect(&db, &opts, source, &original)
    })();
    let closed = sqlite::with(|api| api.db_close(db));
    result.and(closed)
}
