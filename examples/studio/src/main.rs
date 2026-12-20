#![forbid(unsafe_code)]

mod backend;
mod fixture;
mod pipeline;
mod view;

use std::ffi::OsString;
use std::io::{self, BufRead, Read};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use futures::{executor::block_on, FutureExt, StreamExt};
use link::Result;
use link_live::{
    modules::{EventKind, Modules, Subscription as ModuleEvents},
    Event, Subscription, Worker,
};
use link_webview::{Snapshot, WebView};

use backend::{Pinned, WAIT};
use pipeline::{input, preset, Input, Preview, Workspace};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Smoke,
    Timing,
    Window,
    WindowSmoke,
    Live,
    LiveSmoke,
}

#[derive(Debug, Default)]
struct Options {
    mode: Mode,
    db: Option<PathBuf>,
    input: Option<PathBuf>,
    export: Option<PathBuf>,
}

const USAGE: &str = "usage: link-studio [--smoke|--timing|--window|--window-smoke|--live|--live-smoke] [--db PATH] [--input PNG] [--export FILE.gz]";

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
                Some("--live") => Mode::Live,
                Some("--live-smoke") => Mode::LiveSmoke,
                Some("--db" | "--input" | "--export") => {
                    let path = args
                        .next()
                        .filter(|path| {
                            !path.is_empty() && !path.to_string_lossy().starts_with("--")
                        })
                        .ok_or_else(|| input(USAGE))?;
                    let slot = match arg.to_str() {
                        Some("--db") => &mut options.db,
                        Some("--input") => &mut options.input,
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
}

impl LiveSession {
    fn start(app: &mut StudioApp) -> Result<Self> {
        let first = Pinned::env("LIVE_V1")?;
        let next = Pinned::env("LIVE_V2")?;
        let (events, banner) = app.call(move |modules| {
            let events = modules.subscribe(8)?;
            modules.start("counter", &first.path, &first.pin, WAIT)?;
            modules.command("counter", "increment".into())?;
            Ok((events, modules.view("counter")?))
        })?;
        let mut state = Self {
            next,
            events,
            banner,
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
        if options.db.is_some() || options.input.is_some() || options.export.is_some() {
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
    let mut preview = app.preview(image.clone(), 0)?;
    if let Some(path) = options.export {
        pipeline::export(&path, &preview.gzip)?;
    }
    if options.mode == Mode::Smoke {
        println!("{}", link::serde_json::to_string(&preview.report)?);
        return Ok(());
    }
    let mut live = matches!(options.mode, Mode::Live | Mode::LiveSmoke)
        .then(|| LiveSession::start(&mut app))
        .transpose()?;
    let provider = Pinned::env("WEBVIEW")?;
    let mut window = WebView::builder()
        .title("Link Studio")
        .size(1100, 790)
        .build(&provider.path, &provider.pin)?;
    let mut current = window.render(view::render(
        &preview,
        live.as_ref().map(|live| live.banner.as_str()),
    )?)?;
    println!("studio: window ready revision={}", current.revision);
    if options.mode == Mode::WindowSmoke {
        return window.close();
    }
    if options.mode == Mode::LiveSmoke {
        let live = live.as_mut().expect("live smoke enables the module");
        if live.banner != "v1 counter: 1" {
            return Err(io::Error::other("expected the v1 counter state"));
        }
        live.reload(&mut app)?;
        if live.banner != "v2 counter: 3" {
            return Err(io::Error::other("counter did not migrate"));
        }
        let next = app.preview(image, 1)?;
        if next.report.history_rows != preview.report.history_rows + 1
            || next.history.get(1) != preview.history.first()
        {
            return Err(io::Error::other("history did not survive migration"));
        }
        redraw(&mut window, &mut current, &next, Some(&live.banner))?;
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
            let next = app.preview(image.clone(), preset_index)?;
            preview = next;
            redraw(
                &mut window,
                &mut current,
                &preview,
                live.as_ref().map(|live| live.banner.as_str()),
            )?;
        }
        if let (Some((_, events)), Some(live)) = (&controls, &mut live) {
            match events.try_recv() {
                Ok(Console::Quit) | Err(mpsc::TryRecvError::Disconnected) => return window.close(),
                Ok(Console::Reload) => match live.reload(&mut app) {
                    Ok(()) => redraw(&mut window, &mut current, &preview, Some(&live.banner))?,
                    Err(err) => eprintln!("studio: reload rejected: {err}"),
                },
                Ok(Console::Unknown) => eprintln!("studio: enter reload or quit"),
                Err(mpsc::TryRecvError::Empty) => {}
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
    preview: &Preview,
    live: Option<&str>,
) -> Result<()> {
    let next = window.render(view::render(preview, live)?)?;
    if next.pid != current.pid || next.revision <= current.revision {
        return Err(io::Error::other(
            "Studio did not retain its WebView session",
        ));
    }
    *current = next;
    println!(
        "studio: window updated revision={} rows={}",
        current.revision, preview.report.history_rows
    );
    Ok(())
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
