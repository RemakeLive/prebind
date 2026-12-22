use prebind::Result;

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowOptions {
    pub title: String,
    pub width: u32,
    pub height: u32,
}

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowId {
    pub value: u64,
}

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub pid: u32,
    pub revision: u64,
    pub replies: u64,
    pub closed: bool,
}

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub revision: u64,
    pub name: String,
    pub value: String,
}

#[prebind::library(name = "webview", version = 1)]
pub trait Desktop {
    fn open(&mut self, options: WindowOptions) -> Result<WindowId>;
    fn render(&mut self, id: WindowId, html: String, revision: u64) -> Result<Snapshot>;
    fn status(&mut self, id: WindowId) -> Result<Snapshot>;
    fn close(&mut self, id: WindowId) -> Result<()>;
    fn poll_action(&mut self, id: WindowId) -> Result<Option<Action>>;
}
