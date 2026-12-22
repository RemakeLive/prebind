#![forbid(unsafe_code)]

use prebind::{Bytes, Result};
use prebind_live::{hot, state, view, Live, Module, Snapshot, MAX_STATE};

#[state(version = 2)]
#[derive(Clone)]
struct Data {
    text: String,
}

#[hot]
fn apply(state: &mut Data, command: String) -> Result<()> {
    state.text = match command.as_str() {
        "large" => "x".repeat(MAX_STATE),
        "bad-view" => "cannot render".into(),
        _ => command,
    };
    if state.text == "fail" {
        return Err(std::io::Error::other("command failed"));
    }
    Ok(())
}

#[view]
fn render(state: &Data) -> Result<String> {
    if state.text == "cannot render" {
        return Err(std::io::Error::other("view failed"));
    }
    Ok(state.text.clone())
}

#[test]
fn failed_commands_and_invalid_restores_leave_state_untouched() -> Result<()> {
    let mut module = Module::new(
        Data {
            text: "before".into(),
        },
        apply_hot(),
        render_view(),
    )?;
    let original = module.snapshot()?;
    for command in ["fail", "bad-view", "large"] {
        assert!(module.command(command.into()).is_err());
        assert_eq!(module.snapshot()?, original);
    }
    for snapshot in [
        Snapshot {
            version: 3,
            data: original.data.clone(),
        },
        Snapshot {
            version: 1,
            data: original.data.clone(),
        },
        Snapshot {
            version: 2,
            data: Bytes(b"{\"text\":\"after\"} trailing".to_vec()),
        },
        Snapshot {
            version: 2,
            data: Bytes(vec![b' '; MAX_STATE]),
        },
        Snapshot {
            version: 2,
            data: Bytes(b"{\"text\":\"cannot render\"}".to_vec()),
        },
    ] {
        assert!(module.restore(snapshot).is_err());
        assert_eq!(module.snapshot()?, original);
    }
    module.command("after".into())?;
    assert_eq!(module.view()?, "after");
    Ok(())
}
