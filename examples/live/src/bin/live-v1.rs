#![forbid(unsafe_code)]

use prebind::Result;
use prebind_live::{hot, state, view, LiveService, Module};

#[state(version = 1)]
#[derive(Clone)]
struct Counter {
    count: u64,
    label: String,
}

#[hot]
fn apply(state: &mut Counter, command: String) -> Result<()> {
    if command == "increment" {
        state.count = state
            .count
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("counter overflow"))?;
    } else if let Some(label) = command.strip_prefix("label ") {
        state.label = label.into();
    } else {
        return Err(std::io::Error::other("unknown command"));
    }
    Ok(())
}

#[view]
fn render(state: &Counter) -> Result<String> {
    Ok(format!("v1 {}: {}", state.label, state.count))
}

fn main() -> Result<()> {
    let module = Module::new(
        Counter {
            count: 0,
            label: "counter".into(),
        },
        apply_hot(),
        render_view(),
    )?;
    prebind::serve(LiveService(module))
}
