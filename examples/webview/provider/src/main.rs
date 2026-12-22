#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::Duration;

use prebind::Result;
use prebind_webview::{
    validate_html, Action, Desktop, DesktopService, Snapshot, WindowId, WindowOptions,
};

#[path = "../../ui.rs"]
pub mod ui;

const WINDOW_ID: u64 = 1;

struct Start {
    options: WindowOptions,
    ready: SyncSender<Result<ui::Gui>>,
}

struct Provider {
    start: Option<SyncSender<Start>>,
    gui: Option<ui::Gui>,
}

impl Provider {
    fn gui(&self, id: WindowId) -> Result<&ui::Gui> {
        if id.value != WINDOW_ID {
            return Err(io::Error::new(ErrorKind::InvalidInput, "unknown window ID"));
        }
        self.gui
            .as_ref()
            .ok_or_else(|| io::Error::new(ErrorKind::NotConnected, "window has not been opened"))
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        if let Some(gui) = &self.gui {
            gui.disconnect();
        }
    }
}

fn snapshot(state: ui::State) -> Snapshot {
    Snapshot {
        pid: std::process::id(),
        revision: state.revision,
        replies: state.replies,
        closed: state.closed,
    }
}

impl Desktop for Provider {
    fn open(&mut self, options: WindowOptions) -> Result<WindowId> {
        options.validate()?;
        let start = self.start.take().ok_or_else(|| {
            io::Error::new(ErrorKind::AlreadyExists, "only one window per process")
        })?;
        let (ready, receive) = mpsc::sync_channel(1);
        start
            .send(Start { options, ready })
            .map_err(|_| ErrorKind::BrokenPipe)?;
        self.gui = Some(
            receive
                .recv_timeout(Duration::from_secs(30))
                .map_err(|_| io::Error::other("native window startup did not complete"))??,
        );
        Ok(WindowId { value: WINDOW_ID })
    }

    fn render(&mut self, id: WindowId, html: String, revision: u64) -> Result<Snapshot> {
        validate_html(&html)?;
        self.gui(id)?.render(revision, html).map(snapshot)
    }

    fn status(&mut self, id: WindowId) -> Result<Snapshot> {
        self.gui(id)?.status().map(snapshot)
    }

    fn close(&mut self, id: WindowId) -> Result<()> {
        self.gui(id)?.close()
    }

    fn poll_action(&mut self, id: WindowId) -> Result<Option<Action>> {
        Ok(self
            .gui(id)?
            .poll_action()?
            .map(|(revision, name, value)| Action {
                revision,
                name,
                value,
            }))
    }
}

fn main() -> Result<()> {
    let (start, requests) = mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        prebind::serve(DesktopService(Provider {
            start: Some(start),
            gui: None,
        }))
    });
    if let Ok(Start { options, ready }) = requests.recv() {
        let mut opened = false;
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            ui::run_process(options.title, options.width, options.height, |gui| {
                ready.send(Ok(gui)).map_err(|_| ErrorKind::BrokenPipe)?;
                opened = true;
                Ok(())
            })
        }))
        .unwrap_or_else(|_| {
            Err(io::Error::other(
                "could not initialize or run native WebView",
            ))
        });
        if let Err(error) = result {
            if opened {
                return Err(error);
            }
            let _ = ready.send(Err(error));
        }
    }
    worker
        .join()
        .map_err(|_| io::Error::other("provider I/O worker panicked"))?
}
