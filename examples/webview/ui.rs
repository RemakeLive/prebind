#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::rc::Rc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Window, WindowBuilder};
use wry::{NewWindowResponse, WebView, WebViewBuilder};

const READY_TIMEOUT: Duration = Duration::from_secs(5);
const UI_TIMEOUT: Duration = Duration::from_secs(9);
const PAGE_POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; media-src data:; base-uri 'none'; form-action 'none'";
const INITIALIZE: &str = r#"
const linkReady = () => {
    const revision = document.querySelector('meta[name="prebind-revision"]')?.content;
    if (window === window.top && revision) window.ipc.postMessage(`ready:${revision}`);
};
if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', linkReady, { once: true });
} else {
    linkReady();
}
"#;

type Reply<T> = SyncSender<io::Result<T>>;
type Action = (u64, String, String);
type Actions = Rc<RefCell<VecDeque<Action>>>;

#[derive(Clone, Copy, Default)]
pub struct State {
    pub revision: u64,
    pub replies: u64,
    pub closed: bool,
}

enum Message {
    Tick,
    Render(u64, String, Reply<State>),
    Status(Reply<State>),
    PollAction(Reply<Option<Action>>),
    Close(Reply<()>),
    Disconnect,
    Ready(u64),
    Ack(u64),
    Ping(u64),
    PageClose(u64),
}

fn action(body: &str) -> Option<Action> {
    if body.len() > 8300 {
        return None;
    }
    let rest = body.strip_prefix("action:")?;
    let (revision, rest) = rest.split_once(':')?;
    let (name, value) = rest.split_once(':')?;
    let revision = revision.parse::<u64>().ok().filter(|rev| *rev > 0)?;
    if name.is_empty()
        || name.len() > 32
        || value.len() > 8192
        || value.contains('\0')
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
    {
        return None;
    }
    Some((revision, name.into(), value.into()))
}

impl Message {
    fn ipc(body: &str) -> Option<Self> {
        let (kind, value) = body.split_once(':')?;
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let revision = value.parse().ok().filter(|&value| value > 0)?;
        Some(match kind {
            "ready" => Self::Ready(revision),
            "ack" => Self::Ack(revision),
            "ping" => Self::Ping(revision),
            "close" => Self::PageClose(revision),
            _ => return None,
        })
    }
}

pub struct Gui(EventLoopProxy<Message>);

impl Gui {
    fn request<T>(&self, message: impl FnOnce(Reply<T>) -> Message) -> io::Result<T> {
        let (send, receive) = mpsc::sync_channel(1);
        self.0
            .send_event(message(send))
            .map_err(|_| ErrorKind::BrokenPipe)?;
        receive
            .recv_timeout(UI_TIMEOUT)
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => ErrorKind::TimedOut,
                RecvTimeoutError::Disconnected => ErrorKind::BrokenPipe,
            })?
    }

    pub fn render(&self, revision: u64, html: String) -> io::Result<State> {
        self.request(|reply| Message::Render(revision, html, reply))
    }

    pub fn status(&self) -> io::Result<State> {
        self.request(Message::Status)
    }

    pub fn poll_action(&self) -> io::Result<Option<Action>> {
        self.request(Message::PollAction)
    }

    pub fn close(&self) -> io::Result<()> {
        self.request(Message::Close)
    }

    pub fn disconnect(&self) {
        let _ = self.0.send_event(Message::Disconnect);
    }
}

struct Timer(Option<(mpsc::Sender<()>, JoinHandle<()>)>);

impl Timer {
    fn start(events: EventLoopProxy<Message>) -> Self {
        let (stop, wait) = mpsc::channel();
        Self(Some((
            stop,
            thread::spawn(move || {
                while matches!(
                    wait.recv_timeout(Duration::from_millis(20)),
                    Err(RecvTimeoutError::Timeout)
                ) {
                    if events.send_event(Message::Tick).is_err() {
                        break;
                    }
                }
            }),
        )))
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if let Some((stop, worker)) = self.0.take() {
            drop(stop);
            let _ = worker.join();
        }
    }
}

struct Pending {
    revision: u64,
    deadline: Instant,
    awaiting_ack: bool,
    reply: Option<Reply<State>>,
}

impl Pending {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            deadline: Instant::now() + READY_TIMEOUT,
            awaiting_ack: false,
            reply: None,
        }
    }
}

fn page(revision: u64, html: &str) -> String {
    let html = html.strip_prefix("<!doctype html>").unwrap_or(html);
    format!(
        "<!doctype html><meta http-equiv=\"Content-Security-Policy\" content=\"{PAGE_POLICY}\">\
         <meta http-equiv=\"x-dns-prefetch-control\" content=\"off\">\
         <meta name=\"prebind-revision\" content=\"{revision}\">{html}"
    )
}

struct Surface {
    webview: Option<WebView>,
    window: Option<Window>,
    state: State,
    highest: u64,
    pending: Option<Pending>,
    actions: Actions,
}

impl Surface {
    fn begin(&mut self, revision: u64, html: &str) -> io::Result<()> {
        let view = self.webview.as_ref().ok_or_else(closed)?;
        if revision <= self.highest || self.pending.is_some() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "stale revision or render already in progress",
            ));
        }
        self.highest = revision;
        self.actions.borrow_mut().clear();
        view.load_html(&page(revision, html))
            .map_err(io::Error::other)?;
        self.pending = Some(Pending::new(revision));
        Ok(())
    }

    fn ready(&mut self, revision: u64) -> io::Result<()> {
        if let (Some(pending), Some(view)) = (&mut self.pending, &self.webview) {
            if pending.revision == revision && !pending.awaiting_ack {
                pending.awaiting_ack = true;
                let replies = self.state.replies;
                view.evaluate_script(&format!(
                    "if (document.querySelector('meta[name=\"prebind-revision\"]')?.content === '{revision}') {{\
                       window.linkConsole?.connected?.({replies});\
                       window.ipc.postMessage('ack:{revision}');\
                     }}"
                )).map_err(io::Error::other)?;
            }
        }
        Ok(())
    }

    fn close(&mut self) {
        self.state.closed = true;
        drop(self.webview.take());
        drop(self.window.take());
    }
}

fn closed() -> io::Error {
    io::Error::new(ErrorKind::BrokenPipe, "WebView window closed")
}

pub fn run_process(
    title: String,
    width: u32,
    height: u32,
    opened: impl FnOnce(Gui) -> io::Result<()>,
) -> io::Result<State> {
    run(title, width, height, opened, None)
}

pub fn run_source(html: String, smoke: bool) -> io::Result<State> {
    run(
        "Prebind Console".into(),
        820,
        540,
        |_| Ok(()),
        Some((html, smoke)),
    )
}

fn run(
    title: String,
    width: u32,
    height: u32,
    opened: impl FnOnce(Gui) -> io::Result<()>,
    source: Option<(String, bool)>,
) -> io::Result<State> {
    let mut events = EventLoopBuilder::<Message>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(LogicalSize::new(width, height))
        .build(&events)
        .map_err(io::Error::other)?;
    let proxy = events.create_proxy();
    let actions = Actions::default();
    let page_actions = actions.clone();
    let is_source = source.is_some();
    let smoke = source.as_ref().is_some_and(|(_, smoke)| *smoke);
    let builder = WebViewBuilder::new()
        .with_initialization_script(INITIALIZE)
        .with_navigation_handler(|url| url == "about:blank" || url.starts_with("data:text/html"))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            if !is_source && request.body().starts_with("action:") {
                let mut actions = page_actions.borrow_mut();
                if actions.len() < 8 {
                    if let Some(action) = action(request.body()) {
                        actions.push_back(action);
                    }
                }
            } else if let Some(message) = Message::ipc(request.body()) {
                let _ = proxy.send_event(message);
            }
        });
    let builder = match &source {
        Some((html, _)) => builder.with_html(page(1, html)),
        None => builder,
    };
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let container = window
            .default_vbox()
            .ok_or_else(|| io::Error::other("Tao GTK container unavailable"))?;
        builder.build_gtk(container)
    };
    #[cfg(target_os = "windows")]
    let webview = builder.build(&window);
    let mut surface = Surface {
        webview: Some(webview.map_err(io::Error::other)?),
        window: Some(window),
        state: State::default(),
        highest: u64::from(is_source),
        pending: is_source.then(|| Pending::new(1)),
        actions,
    };
    let timer = Timer::start(events.create_proxy());
    opened(Gui(events.create_proxy()))?;

    let mut error = None;
    let exit = events.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        let failed = match event {
            Event::UserEvent(Message::Render(revision, html, reply)) => {
                match surface.begin(revision, &html) {
                    Ok(()) => surface.pending.as_mut().expect("render started").reply = Some(reply),
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
                None
            }
            Event::UserEvent(Message::Status(reply)) => {
                let _ = reply.send(Ok(surface.state));
                None
            }
            Event::UserEvent(Message::PollAction(reply)) => {
                let mut actions = surface.actions.borrow_mut();
                let action = if surface.pending.is_none() && !surface.state.closed {
                    std::iter::from_fn(|| actions.pop_front())
                        .find(|(revision, _, _)| *revision == surface.state.revision)
                } else {
                    None
                };
                let _ = reply.send(Ok(action));
                None
            }
            Event::UserEvent(Message::Ready(revision)) => surface.ready(revision).err(),
            Event::UserEvent(Message::Ack(revision))
                if surface
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.revision == revision && p.awaiting_ack) =>
            {
                let pending = surface.pending.take().expect("matching acknowledgement");
                surface.state.revision = revision;
                if let Some(reply) = pending.reply {
                    let _ = reply.send(Ok(surface.state));
                }
                if smoke {
                    *flow = ControlFlow::Exit;
                }
                None
            }
            Event::UserEvent(Message::Tick)
                if surface
                    .pending
                    .as_ref()
                    .is_some_and(|p| Instant::now() >= p.deadline) =>
            {
                Some(io::Error::new(
                    ErrorKind::TimedOut,
                    "page did not acknowledge its render",
                ))
            }
            Event::UserEvent(Message::Ping(revision))
                if surface.pending.is_none() && revision == surface.state.revision =>
            {
                if let Some(view) = &surface.webview {
                    surface.state.replies = surface.state.replies.saturating_add(1);
                    if let Err(error) = view.evaluate_script(&format!(
                        "window.linkConsole?.pong?.({});",
                        surface.state.replies
                    )) {
                        eprintln!("webview: could not update ping count: {error}");
                    }
                }
                None
            }
            Event::UserEvent(Message::Close(reply)) => {
                surface.close();
                let _ = reply.send(Ok(()));
                None
            }
            Event::UserEvent(Message::Disconnect) => {
                *flow = ControlFlow::Exit;
                None
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                surface.close();
                if is_source {
                    *flow = ControlFlow::Exit;
                }
                surface.pending.is_some().then_some(closed())
            }
            Event::UserEvent(Message::PageClose(revision)) if revision == surface.highest => {
                surface.close();
                if is_source {
                    *flow = ControlFlow::Exit;
                }
                surface.pending.is_some().then_some(closed())
            }
            _ => None,
        };
        if let Some(failed) = failed {
            if let Some(pending) = surface.pending.take() {
                if let Some(reply) = pending.reply {
                    let _ = reply.send(Err(failed));
                } else {
                    error = Some(failed);
                    *flow = ControlFlow::Exit;
                }
            }
        }
    });
    drop(timer);
    surface.close();
    if let Some(error) = error {
        return Err(error);
    }
    if exit != 0 {
        return Err(io::Error::other(format!(
            "native event loop exited with {exit}"
        )));
    }
    Ok(surface.state)
}

#[cfg(test)]
mod action_tests {
    use super::action;

    #[test]
    fn parses_only_bounded_revisioned_action_names() {
        assert_eq!(
            action("action:2:json-pretty:{\"n\":1}").unwrap().2,
            "{\"n\":1}"
        );
        for bad in [
            "action:0:json-pretty:x",
            "action:a:x:y",
            "action:1:../path:z",
            "action:1:ping",
            "action:1:a:\0",
        ] {
            assert!(action(bad).is_none());
        }
        assert!(action(&format!("action:2:json-pretty:{}", "x".repeat(8193))).is_none());
    }
}
