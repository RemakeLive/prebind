#![forbid(unsafe_code)]

mod backend;
mod dashboard;
mod fixture;
mod local;
mod pipeline;
mod view;

use std::ffi::OsString;
use std::io::{self, BufRead, Read};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use futures::{executor::block_on, FutureExt, StreamExt};
use prebind::Result;
use prebind_live::{
    modules::{EventKind, Modules, Subscription as ModuleEvents},
    Event, Subscription, Worker,
};
use prebind_webview::{Snapshot, WebView};

use backend::{Pinned, WAIT};
use dashboard::Dashboard;
use local::{Audio, Files};
use pipeline::{input, preset, Input, Preview, Workspace};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Smoke,
    Timing,
    Window,
    WindowSmoke,
    ActionSmoke,
    Live,
    LiveSmoke,
}

#[derive(Debug, Default)]
struct Options {
    mode: Mode,
    db: Option<PathBuf>,
    input: Option<PathBuf>,
    export: Option<PathBuf>,
    files: Option<PathBuf>,
    audio: Option<PathBuf>,
}

const USAGE: &str = "usage: prebind-studio [--smoke|--timing|--window|--window-smoke|--action-smoke|--live|--live-smoke] [--db PATH] [--input PNG] [--export FILE.gz] [--files DIR] [--audio WAV]";

impl Options {
    fn parse(args: Vec<OsString>) -> Result<Self> {
        let mut options = Self::default();
        let mut mode = None;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let selection = match arg.to_str() {
                Some("--smoke") => Mode::Smoke,
                Some("--timing") => Mode::Timing,
                Some("--window") => Mode::Window,
                Some("--window-smoke") => Mode::WindowSmoke,
                Some("--action-smoke") => Mode::ActionSmoke,
                Some("--live") => Mode::Live,
                Some("--live-smoke") => Mode::LiveSmoke,
                Some("--db" | "--input" | "--export" | "--files" | "--audio") => {
                    let path = args
                        .next()
                        .filter(|path| {
                            !path.is_empty() && !path.to_string_lossy().starts_with("--")
                        })
                        .ok_or_else(|| input(USAGE))?;
                    let slot = match arg.to_str() {
                        Some("--db") => &mut options.db,
                        Some("--input") => &mut options.input,
                        Some("--files") => &mut options.files,
                        Some("--audio") => &mut options.audio,
                        _ => &mut options.export,
                    };
                    if slot.replace(path.into()).is_some() {
                        return Err(input(USAGE));
                    }
                    continue;
                }
                _ => return Err(input(USAGE)),
            };
            if mode.replace(selection).is_some() {
                return Err(input(USAGE));
            }
        }
        options.mode = mode.unwrap_or_default();
        Ok(options)
    }
}

struct StudioApp {
    worker: Worker<Option<Modules<Workspace>>>,
    events: Subscription,
}

impl StudioApp {
    fn open(db: String) -> Result<Self> {
        let worker = Worker::start(4, move || {
            Workspace::open(db).map(|workspace| Some(Modules::new(workspace)))
        })?;
        let events = worker.subscribe(4)?;
        Ok(Self { worker, events })
    }

    fn call<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&mut Modules<Workspace>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        block_on(async {
            let result = self
                .worker
                .call(move |state| work(state.as_mut().ok_or(io::ErrorKind::BrokenPipe)?))
                .await;
            match self.events.next().await.transpose()? {
                Some(Event::Completed) if result.is_ok() => result,
                Some(Event::Failed { .. }) | None if result.is_err() => result,
                _ => Err(io::Error::other("missing asynchronous workbench event")),
            }
        })
    }

    fn preview(&mut self, image: Input, variant: usize) -> Result<Preview> {
        self.call(move |modules| modules.resources_mut().process(&image, preset(variant)))
    }
}

impl Drop for StudioApp {
    fn drop(&mut self) {
        let _ = block_on(self.worker.call(|state| {
            drop(state.take());
            Ok(())
        }));
    }
}

struct LiveSession {
    next: Pinned,
    events: ModuleEvents,
    banner: String,
    generation: u64,
    version: u32,
    migrations: u64,
    rows: Option<u64>,
}

impl LiveSession {
    fn start(app: &mut StudioApp) -> Result<Self> {
        let first = Pinned::env("LIVE_V1")?;
        let next = Pinned::env("LIVE_V2")?;
        let (events, banner, generation, version) = app.call(move |modules| {
            let events = modules.subscribe(8)?;
            modules.start("counter", &first.path, &first.pin, WAIT)?;
            modules.observe("counter")?;
            modules.command("counter", "increment".into())?;
            Ok((
                events,
                modules.view("counter")?,
                modules.session("counter")?.generation,
                modules.snapshot("counter")?.version,
            ))
        })?;
        let mut state = Self {
            next,
            events,
            banner,
            generation,
            version,
            migrations: 0,
            rows: None,
        };
        state.expect(EventKind::Started { version: 1 })?;
        state.expect(EventKind::CommandConfirmed)?;
        Ok(state)
    }

    fn expect(&mut self, expected: EventKind) -> Result<()> {
        let event = self.events.next().now_or_never().flatten().transpose()?;
        if event.is_some_and(|event| event.name == "counter" && event.kind == expected) {
            Ok(())
        } else {
            Err(io::Error::other("missing typed live module event"))
        }
    }

    fn reload(&mut self, app: &mut StudioApp) -> Result<()> {
        let path = self.next.path.clone();
        let pin = self.next.pin.clone();
        let result = app.call(move |modules| {
            let old = modules.session("counter")?;
            let rows = modules.resources_mut().count()?;
            modules.reload("counter", &path, &pin)?;
            let new = modules.session("counter")?;
            if new.generation != old.generation + 1 || modules.resources_mut().count()? != rows {
                return Err(io::Error::other(
                    "live reload did not retain the open database",
                ));
            }
            modules.command("counter", "increment".into())?;
            Ok((
                modules.view("counter")?,
                new.generation,
                rows,
                modules.snapshot("counter")?.version,
            ))
        });
        let (banner, generation, rows, version) = match result {
            Ok(value) => value,
            Err(err) => {
                while let Some(Some(_)) = self.events.next().now_or_never() {}
                return Err(err);
            }
        };
        self.expect(EventKind::Replaced {
            version,
            recovered: false,
        })?;
        self.expect(EventKind::CommandConfirmed)?;
        self.banner = banner;
        self.generation = generation;
        self.version = version;
        self.migrations += 1;
        self.rows = Some(rows);
        println!(
            "studio: module generation={generation}, preserved SQLite rows={rows}, {}",
            self.banner
        );
        Ok(())
    }
}

fn main() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if args.as_slice() == ["--help"] {
        println!("{USAGE}");
        return Ok(());
    }
    run(Options::parse(args)?)
}

fn run(options: Options) -> Result<()> {
    if options.mode == Mode::Timing {
        if options.db.is_some()
            || options.input.is_some()
            || options.export.is_some()
            || options.files.is_some()
            || options.audio.is_some()
        {
            return Err(input(
                "--timing uses only the built-in fixture and in-memory database",
            ));
        }
        return timing();
    }
    let image = Input::read(options.input.as_deref())?;
    let db = options
        .db
        .as_ref()
        .map_or(Some(":memory:"), |path| path.to_str())
        .ok_or_else(|| input("database path must be UTF-8"))?
        .to_owned();
    let mut app = StudioApp::open(db)?;
    if options.mode != Mode::Smoke {
        app.call(|modules| {
            modules.resources_mut().observe();
            Ok(())
        })?;
    }
    let preview = app.preview(image.clone(), 0)?;
    if options.mode == Mode::Smoke {
        if let Some(path) = options.export {
            pipeline::export(&path, &preview.gzip)?;
        }
        println!("{}", prebind::serde_json::to_string(&preview.report)?);
        return Ok(());
    }
    let files = options.files.as_deref().map(Files::open).transpose()?;
    let audio = Audio::open(options.audio.as_deref())?;
    let mut dashboard = Dashboard::new(preview, files, audio, options.export);
    let mut live = matches!(options.mode, Mode::Live | Mode::LiveSmoke)
        .then(|| LiveSession::start(&mut app))
        .transpose()?;
    let provider = Pinned::env("WEBVIEW")?;
    let mut window = WebView::builder()
        .title("Prebind Studio")
        .size(1100, 790)
        .build(&provider.path, &provider.pin)?;
    window.runtime().observe();
    let mut current = window.render(view::render(&dashboard, live.as_ref(), None)?)?;
    println!("studio: window ready revision={}", current.revision);
    if options.mode == Mode::WindowSmoke {
        return window.close();
    }
    if options.mode == Mode::ActionSmoke {
        return action_smoke(&mut window, &mut current, &mut dashboard, &mut app, &image);
    }
    if options.mode == Mode::LiveSmoke {
        let live = live.as_mut().expect("live smoke enables the module");
        if live.banner != "v1 counter: 1" {
            return Err(io::Error::other("expected the v1 counter state"));
        }
        dashboard.active = 9;
        redraw(
            &mut window,
            &mut current,
            &dashboard,
            Some(live),
            Some("live-reload"),
        )?;
        let action = wait_action(&mut window)?;
        dashboard.event(&action, &mut app, &image, Some(live))?;
        if live.banner != "v2 counter: 3" {
            return Err(io::Error::other("counter did not migrate"));
        }
        let next = app.preview(image, 1)?;
        if next.report.history_rows != dashboard.preview.report.history_rows + 1
            || next.history.get(1) != dashboard.preview.history.first()
        {
            return Err(io::Error::other("history did not survive migration"));
        }
        dashboard.active = 8;
        dashboard.refresh(&mut app, &mut window)?;
        if !dashboard.views.iter().any(|p| {
            p.contract.name == "live"
                && p.pid.is_some()
                && p.metrics
                    .is_some_and(|m| m.completed > 0 && m.response_bytes > 0)
        }) {
            return Err(io::Error::other(
                "missing observed replacement live provider",
            ));
        }
        dashboard.active = 9;
        dashboard.preview = next;
        redraw(&mut window, &mut current, &dashboard, Some(live), None)?;
        return window.close();
    }
    let controls = live.is_some().then(console).transpose()?;
    let mut preset_index = 0;
    loop {
        let state = window.status()?;
        if state.closed {
            return Ok(());
        }
        if state.replies > current.replies {
            preset_index ^= 1;
            match app.preview(image.clone(), preset_index) {
                Ok(next) => {
                    dashboard.preview = next;
                    dashboard.profile = preset(preset_index);
                    dashboard.blur = 0.0;
                    dashboard.active = 0;
                    dashboard.message = "Alternate preset processed".into();
                    dashboard.error = false;
                }
                Err(error) => action_error(&mut dashboard, error),
            }
            redraw(&mut window, &mut current, &dashboard, live.as_ref(), None)?;
        }
        if let Some(action) = window.poll_action()? {
            if let Err(error) = dashboard.event(&action, &mut app, &image, live.as_mut()) {
                action_error(&mut dashboard, error);
            }
            dashboard.refresh(&mut app, &mut window)?;
            redraw(&mut window, &mut current, &dashboard, live.as_ref(), None)?;
        }
        if let (Some((_, events)), Some(live)) = (&controls, &mut live) {
            match events.try_recv() {
                Ok(Console::Quit) => return window.close(),
                Ok(Console::Reload) => match live.reload(&mut app) {
                    Ok(()) => redraw(&mut window, &mut current, &dashboard, Some(live), None)?,
                    Err(err) => eprintln!("studio: reload rejected: {err}"),
                },
                Ok(Console::Unknown) => eprintln!("studio: enter reload or quit"),
                Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => {}
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn timing() -> Result<()> {
    let image = Input::read(None)?;
    let start = Instant::now();
    let mut app = StudioApp::open(":memory:".into())?;
    println!("open,0,{}", start.elapsed().as_nanos());
    let start = Instant::now();
    let first = app.preview(image.clone(), 0)?;
    println!("first,0,{}", start.elapsed().as_nanos());
    for i in 1..=105 {
        let start = Instant::now();
        let next = app.preview(image.clone(), 0)?;
        let ns = start.elapsed().as_nanos();
        if next.png != first.png || next.gzip != first.gzip || next.report.history_rows != i + 1 {
            return Err(io::Error::other("inconsistent preview or SQLite history"));
        }
        if i > 5 {
            println!("preview,{},{}", i - 5, ns);
        }
    }
    Ok(())
}

fn redraw(
    window: &mut WebView,
    current: &mut Snapshot,
    dashboard: &Dashboard,
    live: Option<&LiveSession>,
    smoke: Option<&str>,
) -> Result<()> {
    let next = window.render(view::render(dashboard, live, smoke)?)?;
    if next.pid != current.pid || next.revision <= current.revision {
        return Err(io::Error::other(
            "Studio did not retain its WebView session",
        ));
    }
    *current = next;
    println!(
        "studio: window updated revision={} rows={}",
        current.revision, dashboard.preview.report.history_rows
    );
    Ok(())
}

fn action_error(dashboard: &mut Dashboard, error: io::Error) {
    dashboard.error = true;
    dashboard.message = error.to_string().chars().take(300).collect();
}

fn wait_action(window: &mut WebView) -> Result<prebind_webview::Action> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(action) = window.poll_action()? {
            return Ok(action);
        }
        thread::sleep(Duration::from_millis(25));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "no action received from rendered WebView controls",
    ))
}

fn action_smoke(
    window: &mut WebView,
    current: &mut Snapshot,
    dashboard: &mut Dashboard,
    app: &mut StudioApp,
    image: &Input,
) -> Result<()> {
    let old_png = dashboard.preview.png.clone();
    let old_rows = dashboard.preview.report.history_rows;
    let mut controls = vec![
        ("image-apply", "image-apply", 0),
        ("nav-database", "navigate", 1),
        ("db-filter", "db-filter", 1),
        ("nav-http", "navigate", 2),
        ("http-refresh", "http-refresh", 2),
        ("nav-json", "navigate", 3),
        ("json-pretty", "json-pretty", 3),
        ("nav-files", "navigate", 4),
    ];
    let inspect_file = dashboard
        .files
        .as_ref()
        .is_some_and(|files| !files.names.is_empty());
    if inspect_file {
        controls.push(("file-0", "file-preview", 4));
    }
    controls.extend([
        ("nav-media", "navigate", 5),
        ("nav-providers", "navigate", 6),
        ("nav-contracts", "navigate", 7),
        ("contract-filter", "contract-filter", 7),
        ("nav-runtime", "navigate", 8),
        ("runtime-refresh", "refresh", 8),
    ]);
    for (id, expected, tool) in controls {
        redraw(window, current, dashboard, None, Some(id))?;
        let action = wait_action(window)?;
        if action.name != expected || action.revision != current.revision {
            return Err(input("unexpected scripted WebView action"));
        }
        dashboard.event(&action, app, image, None)?;
        dashboard.refresh(app, window)?;
        if dashboard.active != tool {
            return Err(input("scripted action selected the wrong tool"));
        }
    }
    for (label, valid) in [
        ("blur settings", dashboard.blur == 3.0),
        ("blurred PNG bytes", dashboard.preview.png != old_png),
        (
            "SQLite insert",
            dashboard.preview.report.history_rows == old_rows + 1,
        ),
        ("SQLite history", !dashboard.history.is_empty()),
        ("HTTP response", dashboard.http.is_some()),
        ("formatted JSON", dashboard.json.contains('\n')),
        ("file preview", !inspect_file || dashboard.file.is_some()),
        (
            "Studio contract",
            dashboard.views.iter().any(|p| {
                p.contract.name == "studio"
                    && p.contract.methods.iter().any(|m| m.name == "db_query")
            }),
        ),
    ] {
        if !valid {
            return Err(io::Error::other(format!(
                "unexpected action smoke result: {label}"
            )));
        }
    }
    for provider in dashboard.views.iter().filter(|p| !p.direct) {
        if !provider
            .metrics
            .is_some_and(|m| m.request_bytes > 0 && m.response_bytes > 0 && m.completed > 0)
        {
            return Err(io::Error::other(format!(
                "missing action-smoke IPC traffic for {}: {:?}",
                provider.contract.name, provider.metrics
            )));
        }
    }
    redraw(window, current, dashboard, None, None)?;
    println!(
        "studio: action smoke verified image blur, SQLite, HTTP, JSON, contracts and IPC counters"
    );
    window.close()
}

enum Console {
    Reload,
    Quit,
    Unknown,
}

fn console() -> Result<(thread::JoinHandle<()>, mpsc::Receiver<Console>)> {
    let (send, receive) = mpsc::sync_channel(4);
    let worker = thread::Builder::new()
        .name("studio-commands".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                let mut line = String::new();
                let command = match (&mut stdin).take(1025).read_line(&mut line) {
                    Ok(1..=1024) if line.trim() == "reload" => Console::Reload,
                    Ok(1..=1024) if line.trim() != "quit" => Console::Unknown,
                    Ok(0) | Err(_) => return,
                    _ => Console::Quit,
                };
                let closing = matches!(command, Console::Quit);
                if send.send(command).is_err() || closing {
                    return;
                }
            }
        })?;
    println!("studio: enter reload or quit in the terminal");
    Ok((worker, receive))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_reject_conflicting_modes_and_missing_values() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(OsString::from).collect());
        assert_eq!(parse(&[]).unwrap().mode, Mode::Smoke);
        assert_eq!(
            parse(&["--db", "local.sqlite", "--window"]).unwrap().mode,
            Mode::Window
        );
        assert!(parse(&["--smoke", "--window"]).is_err());
        assert!(parse(&["--input", "--smoke"]).is_err());
        assert!(parse(&["--db", "one", "--db", "two"]).is_err());
    }
}
