#![forbid(unsafe_code)]

#[prebind::exports(name = "history", version = 1, api = History)]
pub mod history {
    #[prebind::export]
    pub fn current(_key: String) -> u64 {
        42
    }

    #[prebind::export]
    #[deprecated(note = "Use current instead")]
    pub fn read(key: String) -> u64 {
        current(key)
    }
}

fn main() -> prebind::Result<()> {
    prebind::serve(history::HistoryService(history::HistoryProvider))
}
