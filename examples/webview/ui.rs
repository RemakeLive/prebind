#![forbid(unsafe_code)]

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
compile_error!("the WebView example supports Linux and Windows");

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::{NewWindowResponse, WebView, WebViewBuilder};

static STARTED: AtomicBool = AtomicBool::new(false);
const WAKE_INTERVAL: Duration = Duration::from_millis(20);
const DEV_ACK_TIMEOUT: Duration = Duration::from_secs(5);

enum Message {
    Tick,
    Ready(Option<u64>),
    Ack(Option<u64>),
    Ping,
    Close,
}

struct WakeTimer(Option<(Sender<()>, JoinHandle<()>)>);

impl Drop for WakeTimer {
    fn drop(&mut self) {
        if let Some((cancel, worker)) = self.0.take() {
            drop(cancel);
            let _ = worker.join();
        }
    }
}

impl Message {
    fn parse(body: &str) -> Option<Self> {
        Some(match body {
            "ready" => Self::Ready(None),
            "ack" => Self::Ack(None),
            "ping" => Self::Ping,
            "close" => Self::Close,
            _ => {
                let (kind, value) = body.split_once(':')?;
                let revision = parse_revision(value)?;
                match kind {
                    "ready" => Self::Ready(Some(revision)),
                    "ack" => Self::Ack(Some(revision)),
                    _ => return None,
                }
            }
        })
    }
}

#[derive(PartialEq)]
enum Connection {
    Pending,
    AwaitingAck,
    Connected,
}

pub fn run(html: &str, smoke: bool) -> Result<&'static str, String> {
    run_window(html, smoke, None)
}

pub fn run_dev(path: &Path) -> Result<&'static str, String> {
    let html = fs::read_to_string(path).map_err(|err| format!("cannot read preview: {err}"))?;
    let revision = page_revision(&html).ok_or("missing or invalid initial preview revision")?;
    run_window(
        &html,
        false,
        Some(Preview {
            path,
            stop: path.with_extension("stop"),
            seen: html.clone(),
            revision,
            read_failed: false,
        }),
    )
}

fn parse_revision(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|&number| number > 0)
}

fn page_revision(html: &str) -> Option<u64> {
    let (_, start) = html.split_once("<html ")?;
    let (opening, _) = start.split_once('>')?;
    let (_, value) = opening.split_once("data-link-revision=\"")?;
    parse_revision(value.split_once('"')?.0)
}

struct Preview<'a> {
    path: &'a Path,
    stop: PathBuf,
    seen: String,
    revision: u64,
    read_failed: bool,
}

impl Preview<'_> {
    fn reload(&mut self, webview: &WebView) -> bool {
        let html = match fs::read_to_string(self.path) {
            Ok(html) => html,
            Err(err) => {
                if !self.read_failed {
                    eprintln!("link-dev: cannot read preview: {err}");
                    self.read_failed = true;
                }
                return false;
            }
        };
        self.read_failed = false;
        if html == self.seen {
            return false;
        }
        self.seen = html;
        let Some(revision) = page_revision(&self.seen) else {
            eprintln!("link-dev: ignored preview without a valid revision");
            return false;
        };
        if revision <= self.revision {
            return false;
        }
        if let Err(err) = webview.load_html(&self.seen) {
            eprintln!("link-dev: could not load preview rev={revision}: {err}");
            return false;
        }
        self.revision = revision;
        true
    }
}

fn run_window(
    html: &str,
    smoke: bool,
    mut preview: Option<Preview<'_>>,
) -> Result<&'static str, String> {
    #[cfg(target_os = "linux")]
    {
        let process = std::process::id().to_string();
        let thread = std::fs::read_link("/proc/thread-self")
            .map_err(|e| format!("cannot verify the main thread via /proc/thread-self: {e}"))?;
        if thread.file_name() != Some(process.as_ref()) {
            return Err("start the WebView from the process main thread".into());
        }
    }
    if STARTED.swap(true, Ordering::AcqRel) {
        return Err("the WebView example can only be started once per process".into());
    }

    let mut events = EventLoopBuilder::<Message>::with_user_event().build();
    let proxy = events.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Link Console")
        .with_inner_size(LogicalSize::new(820, 540))
        .with_resizable(true)
        .build(&events)
        .map_err(|e| e.to_string())?;
    let builder = WebViewBuilder::new()
        .with_html(html)
        .with_navigation_handler(|url| url == "about:blank")
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            if let Some(event) = Message::parse(request.body()) {
                let _ = proxy.send_event(event);
            }
        });
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let container = window
            .default_vbox()
            .ok_or("Tao did not provide a GTK container")?;
        builder.build_gtk(container)
    };
    #[cfg(target_os = "windows")]
    let webview = builder.build(&window);
    let webview = webview.map_err(|e| e.to_string())?;

    let timer = WakeTimer((preview.is_some() || smoke).then(|| {
        let wake = events.create_proxy();
        let (cancel, wait) = mpsc::channel();
        let worker = thread::spawn(move || {
            while matches!(
                wait.recv_timeout(WAKE_INTERVAL),
                Err(RecvTimeoutError::Timeout)
            ) {
                if wake.send_event(Message::Tick).is_err() {
                    break;
                }
            }
        });
        (cancel, worker)
    }));
    let deadline = smoke.then(|| Instant::now() + Duration::from_secs(10));
    let mut dev_ack = preview.as_ref().map(|_| Instant::now() + DEV_ACK_TIMEOUT);
    let mut connection = Connection::Pending;
    let mut replies = 0u64;
    let mut error = None;
    let exit = events.run_return(|event, _, flow| {
        let now = Instant::now();
        if deadline.is_some_and(|end| now >= end) {
            error = Some("timed out waiting for the page's ACK".into());
            *flow = ControlFlow::Exit;
            return;
        }
        if let (Event::UserEvent(Message::Tick), Some(page)) = (&event, &mut preview) {
            if page.stop.exists() {
                *flow = ControlFlow::Exit;
                return;
            }
            if page.reload(&webview) {
                connection = Connection::Pending;
                dev_ack = Some(now + DEV_ACK_TIMEOUT);
            }
            if dev_ack.is_some_and(|end| now >= end) {
                eprintln!(
                    "link-dev: preview rev={} did not acknowledge; fix the page and save again",
                    page.revision
                );
                dev_ack = None;
            }
        }
        *flow = ControlFlow::Wait;
        let revision = preview.as_ref().map(|page| page.revision);
        let script = match event {
            Event::UserEvent(Message::Ready(page))
                if page == revision && connection == Connection::Pending =>
            {
                connection = Connection::AwaitingAck;
                Some(format!("window.linkConsole.connected({replies});"))
            }
            Event::UserEvent(Message::Ack(page))
                if page == revision && connection == Connection::AwaitingAck =>
            {
                connection = Connection::Connected;
                if let Some(revision) = revision {
                    dev_ack = None;
                    println!(
                        "link-dev: ready rev={revision} pid={} replies={replies}",
                        std::process::id()
                    );
                }
                if smoke {
                    *flow = ControlFlow::Exit;
                }
                None
            }
            Event::UserEvent(Message::Ping) if connection == Connection::Connected => {
                replies = replies.saturating_add(1);
                Some(format!("window.linkConsole.pong({replies});"))
            }
            Event::UserEvent(Message::Close)
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *flow = ControlFlow::Exit;
                None
            }
            _ => None,
        };
        if let Some(script) = script {
            if let Err(err) = webview.evaluate_script(&script) {
                if preview.is_some() {
                    eprintln!("link-dev: could not update the page: {err}");
                } else {
                    error = Some(format!("could not update the page: {err}"));
                    *flow = ControlFlow::Exit;
                }
            }
        }
    });
    drop(timer);
    drop(webview);
    drop(window);

    if let Some(err) = error {
        Err(err)
    } else if exit != 0 {
        Err(format!("native event loop failed with code {exit}"))
    } else if connection == Connection::Connected {
        Ok("ready")
    } else if smoke {
        Err("WebView closed before the page's ACK".into())
    } else {
        Ok("closed")
    }
}
