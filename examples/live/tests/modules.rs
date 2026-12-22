#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use futures::{executor::block_on, StreamExt};
use prebind_live::modules::{EventKind, Modules, Operation};
use prebind_live_example::LedgerClient;

const TIMEOUT: Duration = Duration::from_secs(5);

#[test]
fn replacement_keeps_an_independent_module_subscription_and_pinned_resource() -> io::Result<()> {
    let first = Path::new(env!("CARGO_BIN_EXE_live-v1"));
    let next = Path::new(env!("CARGO_BIN_EXE_live-v2"));
    let ledger = Path::new(env!("CARGO_BIN_EXE_live-ledger"));
    let stable = Path::new(env!("CARGO_BIN_EXE_live-fixture"));
    let mut modules = Modules::new(LedgerClient::resolve(prebind::Runtime::spawn(
        ledger,
        &prebind::digest(ledger)?,
        TIMEOUT,
    )?)?);
    modules.resources_mut().deposit(19)?;
    let mut events = modules.subscribe(16)?;
    modules.start("counter", first, &prebind::digest(first)?, TIMEOUT)?;
    modules.start("stable", stable, &prebind::digest(stable)?, TIMEOUT)?;
    assert!(modules
        .start("counter", next, &prebind::digest(next)?, TIMEOUT)
        .is_err());
    let before = modules.session("counter")?;
    let independent = modules.session("stable")?;
    modules.command("stable", "increment".into())?;
    let stable_snapshot = modules.snapshot("stable")?.clone();

    modules.command("counter", "label ".into())?;
    modules.command("counter", "increment".into())?;
    let confirmed = modules.snapshot("counter")?.clone();
    let valid_pin = prebind::digest(next)?;
    assert_eq!(
        modules
            .reload("counter", next, &"0".repeat(64))
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    assert!(modules
        .reload("counter", next, &valid_pin)
        .unwrap_err()
        .to_string()
        .contains("non-empty label"));
    assert_eq!(modules.session("counter")?, before);
    assert_eq!(*modules.snapshot("counter")?, confirmed);
    assert_eq!(modules.resources_mut().balance()?, 19);

    modules.command("counter", "label ledger".into())?;
    modules.reload("counter", next, &valid_pin)?;
    let replacement = modules.session("counter")?;
    assert_eq!(replacement.generation, before.generation + 1);
    assert_ne!(replacement, before);
    let balance = modules.resources_mut().deposit(23)?;
    assert_eq!(balance, 42);
    modules.command("counter", format!("label balance={balance}"))?;
    modules.command("counter", "increment".into())?;
    assert_eq!(modules.view("counter")?, "v2 balance=42: 3");
    assert_eq!(modules.session("stable")?, independent);
    assert_eq!(*modules.snapshot("stable")?, stable_snapshot);
    assert!(modules.command("stable", "crash".into()).is_err());
    modules.recover("stable")?;
    assert_ne!(modules.session("stable")?, independent);
    assert_eq!(*modules.snapshot("stable")?, stable_snapshot);
    assert_eq!(modules.session("counter")?, replacement);
    assert_eq!(modules.resources_mut().balance()?, 42);

    drop(modules);
    let events = block_on(async move { events.by_ref().collect::<Vec<_>>().await })
        .into_iter()
        .collect::<io::Result<Vec<_>>>()?;
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event.kind,
                EventKind::Failed {
                    operation: Operation::Reload,
                    ..
                }
            ) && event.session == before)
            .count(),
        2
    );
    assert!(events.iter().any(|event| event.name == "counter"
        && event.session == replacement
        && event.kind
            == EventKind::Replaced {
                version: 2,
                recovered: false
            }));
    assert!(events.iter().any(|event| event.name == "stable"
        && event.kind
            == EventKind::Replaced {
                version: 1,
                recovered: true
            }));
    Ok(())
}

#[test]
fn module_backlog_overflow_does_not_close_other_subscribers() -> io::Result<()> {
    let path = Path::new(env!("CARGO_BIN_EXE_live-v1"));
    let mut modules = Modules::new(());
    let mut slow = modules.subscribe(1)?;
    let mut ready = modules.subscribe(4)?;
    modules.start("counter", path, &prebind::digest(path)?, TIMEOUT)?;
    modules.command("counter", "increment".into())?;
    block_on(async {
        assert!(
            matches!(slow.next().await, Some(Ok(event)) if matches!(event.kind, EventKind::Started { version: 1 }))
        );
        assert!(matches!(slow.next().await, Some(Err(err)) if err.kind() == ErrorKind::WouldBlock));
        assert!(slow.next().await.is_none());
        assert!(ready.next().await.unwrap().is_ok());
        assert_eq!(
            ready.next().await.unwrap()?.kind,
            EventKind::CommandConfirmed
        );
        Ok(())
    })
}
