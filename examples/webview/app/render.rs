#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

#[path = "src/logic.rs"]
mod logic;
#[path = "src/view.rs"]
mod view;

fn main() -> io::Result<()> {
    let mut template = String::new();
    io::stdin().read_to_string(&mut template)?;
    io::stdout()
        .lock()
        .write_all(view::render(&template).as_bytes())
}
