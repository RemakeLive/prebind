#![forbid(unsafe_code)]

use prebind::Result;
use prebind_live::{hot, state, view, LiveService, Module};

#[state(version = 1)]
#[derive(Clone)]
struct Fixture {
    count: u64,
}

#[hot]
fn apply(state: &mut Fixture, command: String) -> Result<()> {
    state.count += 1;
    match command.as_str() {
        "increment" => Ok(()),
        "crash" => std::process::exit(4),
        _ => Err(std::io::Error::other(
            "command failed after modifying the clone",
        )),
    }
}

#[view]
fn render(state: &Fixture) -> Result<String> {
    Ok(state.count.to_string())
}

fn main() -> Result<()> {
    prebind::serve(LiveService(Module::new(
        Fixture { count: 0 },
        apply_hot(),
        render_view(),
    )?))
}
