#![forbid(unsafe_code)]

use prebind::Result;
use prebind_live::{hot, state, view, LiveService, Module, Snapshot};

#[prebind::data]
struct Earlier {
    count: u64,
    label: String,
}

#[state(version = 2)]
#[derive(Clone)]
struct Counter {
    count: u64,
    label: String,
    step: u64,
}

fn migrate(snapshot: Snapshot) -> Result<Counter> {
    if snapshot.version != 1 {
        return Err(std::io::Error::other("expected state version 1"));
    }
    let Earlier { count, label } = prebind::serde_json::from_slice(&snapshot.data)?;
    if label.is_empty() {
        return Err(std::io::Error::other(
            "migration requires a non-empty label",
        ));
    }
    Ok(Counter {
        count,
        label,
        step: 2,
    })
}

#[hot]
fn apply(state: &mut Counter, command: String) -> Result<()> {
    if command == "increment" {
        state.count = state
            .count
            .checked_add(state.step)
            .ok_or_else(|| std::io::Error::other("counter overflow"))?;
    } else if let Some(label) = command.strip_prefix("label ") {
        if label.is_empty() {
            return Err(std::io::Error::other("expected a non-empty label"));
        }
        state.label = label.into();
    } else {
        return Err(std::io::Error::other("unknown command"));
    }
    Ok(())
}

#[view]
fn render(state: &Counter) -> Result<String> {
    Ok(format!("v2 {}: {}", state.label, state.count))
}

fn main() -> Result<()> {
    let module = Module::new(
        Counter {
            count: 0,
            label: "counter".into(),
            step: 2,
        },
        apply_hot(),
        render_view(),
    )?;
    prebind::serve(LiveService(module.with_migration(migrate)))
}
