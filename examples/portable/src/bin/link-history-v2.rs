#![forbid(unsafe_code)]

#[link::exports(name = "history", version = 1, api = History)]
pub mod history {
    #[link::export]
    pub fn current(_key: String) -> u64 {
        42
    }

    #[link::export]
    #[deprecated(note = "Use current instead")]
    pub fn read(key: String) -> u64 {
        current(key)
    }
}

fn main() -> link::Result<()> {
    link::serve(history::HistoryService(history::HistoryProvider))
}
