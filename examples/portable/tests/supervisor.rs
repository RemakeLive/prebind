#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use prebind::{json, Contract, Field, Method, RestartPolicy, Supervisor, Type};

const TIMEOUT: Duration = Duration::from_secs(5);

fn fixture() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_prebind-supervisor-fixture"))
}

fn contract() -> Contract {
    Contract {
        name: "supervisor_fixture".into(),
        version: 1,
        methods: vec![
            Method {
                name: "terminate".into(),
                params: vec![],
                output: Type::Unit,
            },
            Method {
                name: "increment".into(),
                params: vec![Field {
                    name: "amount".into(),
                    ty: Type::U32,
                }],
                output: Type::U32,
            },
        ],
    }
}

fn copy(dir: &Path) -> io::Result<PathBuf> {
    let path = dir.join(fixture().file_name().expect("fixture basename"));
    fs::copy(fixture(), &path)?;
    Ok(path)
}

#[cfg(target_os = "linux")]
#[test]
fn limited_sessions_keep_the_same_soft_and_hard_limits_after_restart() -> io::Result<()> {
    const LIMIT: u64 = 536_870_912;
    let source = fixture();
    let pin = prebind::digest(source)?;
    let policy = RestartPolicy {
        max_restarts: 1,
        cooldown: Duration::from_secs(60),
    };
    let spawn =
        |pin, limit| Supervisor::spawn_limited(source, pin, contract(), TIMEOUT, policy, limit);
    for invalid_limit in [0, u64::MAX] {
        assert_eq!(
            spawn(&pin, invalid_limit).err().unwrap().kind(),
            ErrorKind::InvalidInput
        );
    }
    let wrong_pin = "0".repeat(64);
    assert_eq!(
        spawn(&wrong_pin, LIMIT).err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );
    let mut supervisor = spawn(&pin, LIMIT)?;
    let assert_limits = |runtime: &mut prebind::Runtime| -> io::Result<()> {
        let pid = runtime.provider_pid().expect("fixture is running");
        let limits = fs::read_to_string(format!("/proc/{pid}/limits"))?;
        let limits = limits
            .lines()
            .find_map(|line| line.strip_prefix("Max address space"))
            .expect("kernel exposes the virtual address-space limit");
        assert!(limits
            .split_ascii_whitespace()
            .eq(["536870912", "536870912", "bytes"]));
        Ok(())
    };
    supervisor.with(|runtime, generation| {
        assert_eq!(generation, 1);
        assert_limits(runtime)
    })?;
    supervisor.restart()?;
    assert_eq!(supervisor.generation(), 2);
    supervisor.with_idempotent_retry(|runtime, generation| {
        assert_limits(runtime)?;
        match generation {
            2 => runtime.call("terminate", json!({})),
            3 => runtime.call("ping", json!({})),
            _ => panic!("unexpected session generation"),
        }
    })?;
    assert_eq!(supervisor.generation(), 3);
    Ok(())
}

#[test]
fn loss_is_never_replayed_and_a_new_generation_has_no_old_session_state() -> io::Result<()> {
    let source = fixture();
    let mut supervisor = Supervisor::spawn(
        source,
        &prebind::digest(source)?,
        contract(),
        TIMEOUT,
        RestartPolicy {
            max_restarts: 1,
            cooldown: Duration::from_secs(60),
        },
    )?;
    let initial_pid = supervisor.with(|runtime, generation| {
        assert_eq!(generation, 1);
        let metrics = runtime.observe();
        let ids = runtime.bind(contract(), ["increment"])?;
        assert_eq!(runtime.call_typed::<u32>(ids[0], (4u32,))?, 4);
        assert!(runtime.call("unknown", json!({})).is_err());
        assert!(runtime.call("increment", json!({"wrong": 8})).is_err());
        assert!(runtime.call_typed::<u32>(ids[0], ("wrong",)).is_err());
        let result = runtime.call("ordinary_error", json!({})).unwrap_err();
        assert_eq!(result.to_string(), "ordinary fixture error");
        assert_eq!(runtime.call("increment", json!({"amount": 2}))?, json!(6));
        let methods = metrics.methods();
        assert_eq!(methods.len(), 2);
        assert_eq!(methods["increment"].completed, 2);
        assert_eq!(methods["increment"].failed, 0);
        assert_eq!(methods["increment"].latency_buckets.iter().sum::<u64>(), 2);
        assert_eq!(methods["ordinary_error"].failed, 1);
        assert_eq!(metrics.to_json()["runtime"]["failed"], 1);
        assert!(metrics.snapshot().request_bytes > 0);
        assert!(metrics.snapshot().response_bytes > 0);
        Ok(runtime.provider_pid().unwrap())
    })?;
    assert!(supervisor.health());
    let mut called = 0;
    let error = supervisor
        .with(|runtime, generation| {
            assert_eq!(generation, 1);
            assert_eq!(runtime.provider_pid(), Some(initial_pid));
            called += 1;
            runtime.call("terminate", json!({}))
        })
        .unwrap_err();
    assert_eq!(called, 1);
    assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
    assert!(error.to_string().contains("provider closed stdout"));
    assert!(!supervisor.health());
    assert_eq!(supervisor.generation(), 1);
    supervisor.with(|runtime, generation| {
        assert_eq!(generation, 2);
        assert_eq!(runtime.call("increment", json!({"amount": 2}))?, json!(2));
        Ok(())
    })?;
    assert!(supervisor
        .with(|runtime, _| runtime.call("terminate", json!({})))
        .is_err());
    assert_eq!(
        supervisor
            .with(|_, _| -> io::Result<()> { panic!("breaker invoked operation") })
            .unwrap_err()
            .kind(),
        ErrorKind::WouldBlock
    );
    supervisor.restart()?;
    assert_eq!(supervisor.generation(), 3);
    assert!(supervisor.health());
    Ok(())
}

#[test]
fn failed_pin_check_consumes_budget_and_explicit_restart_rechecks_contract() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = copy(tmp.path())?;
    let pin = prebind::digest(&path)?;
    let mut invalid_contract = contract();
    invalid_contract.name = "different_provider".into();
    assert!(Supervisor::spawn(
        &path,
        &pin,
        invalid_contract,
        TIMEOUT,
        RestartPolicy {
            max_restarts: 1,
            cooldown: Duration::ZERO
        }
    )
    .is_err());
    let mut supervisor = Supervisor::spawn(
        &path,
        &pin,
        contract(),
        TIMEOUT,
        RestartPolicy {
            max_restarts: 1,
            cooldown: Duration::from_secs(60),
        },
    )?;
    supervisor
        .with(|runtime, _| runtime.call("terminate", json!({})))
        .unwrap_err();
    OpenOptions::new()
        .append(true)
        .open(&path)?
        .write_all(b"changed")?;
    let unexpected =
        |_: &mut prebind::Runtime, _| -> io::Result<()> { panic!("pin failure invoked operation") };
    assert_eq!(
        supervisor
            .with_idempotent_retry(unexpected)
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(supervisor.generation(), 1);
    assert_eq!(
        supervisor.heartbeat("ping").unwrap_err().kind(),
        ErrorKind::BrokenPipe
    );
    assert_eq!(
        supervisor
            .with_idempotent_retry(unexpected)
            .unwrap_err()
            .kind(),
        ErrorKind::WouldBlock
    );
    assert_eq!(
        supervisor.restart().unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    copy(tmp.path())?;
    supervisor.restart()?;
    assert_eq!(supervisor.generation(), 2);
    Ok(())
}

#[test]
fn heartbeat_validates_the_method_and_never_restarts_after_timeout() -> io::Result<()> {
    let source = fixture();
    let mut supervisor = Supervisor::spawn(
        source,
        &prebind::digest(source)?,
        contract(),
        Duration::from_millis(900),
        RestartPolicy {
            max_restarts: 1,
            cooldown: Duration::from_secs(60),
        },
    )?;
    let metrics = supervisor.with(|runtime, _| Ok(runtime.observe()))?;
    for method in ["increment", "missing"] {
        assert_eq!(
            supervisor.heartbeat(method).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    assert!(metrics.methods().is_empty());
    supervisor.heartbeat("ping")?;
    assert_eq!(metrics.methods()["ping"].completed, 1);
    assert_eq!(
        supervisor.heartbeat("stall").unwrap_err().kind(),
        ErrorKind::TimedOut
    );
    assert_eq!(metrics.methods()["stall"].failed, 1);
    assert!(!supervisor.health());
    assert_eq!(
        supervisor.heartbeat("ping").unwrap_err().kind(),
        ErrorKind::BrokenPipe
    );
    assert_eq!(supervisor.generation(), 1);
    supervisor.with(|runtime, generation| {
        assert_eq!(generation, 2);
        runtime.call("ping", json!({})).map(|_| ())
    })?;
    assert!(supervisor.health());
    Ok(())
}

#[test]
fn idempotent_retry_recovers_one_lost_call_but_not_a_live_provider_error() -> io::Result<()> {
    let source = fixture();
    let mut supervisor = Supervisor::spawn(
        source,
        &prebind::digest(source)?,
        contract(),
        TIMEOUT,
        RestartPolicy {
            max_restarts: 1,
            cooldown: Duration::from_secs(60),
        },
    )?;
    let mut generations = Vec::new();
    assert_eq!(
        supervisor.with_idempotent_retry(|runtime, generation| {
            generations.push(generation);
            let method = if generation == 1 { "terminate" } else { "ping" };
            runtime.call(method, json!({})).map(|_| generation)
        })?,
        2
    );
    assert_eq!(generations, [1, 2]);
    let error = supervisor
        .with_idempotent_retry(|runtime, generation| {
            generations.push(generation);
            runtime.call("ordinary_error", json!({}))
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "ordinary fixture error");
    assert_eq!(generations, [1, 2, 2]);
    let error = supervisor
        .with_idempotent_retry(|_, generation| -> io::Result<()> {
            generations.push(generation);
            Err(ErrorKind::ConnectionReset.into())
        })
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionReset);
    assert_eq!(generations, [1, 2, 2, 2]);
    supervisor.heartbeat("ping")?;
    Ok(())
}

#[test]
fn idempotent_retry_is_bounded_and_cannot_bypass_the_breaker() -> io::Result<()> {
    let source = fixture();
    let mut supervisor = Supervisor::spawn(
        source,
        &prebind::digest(source)?,
        contract(),
        TIMEOUT,
        RestartPolicy {
            max_restarts: 2,
            cooldown: Duration::from_secs(60),
        },
    )?;
    let mut generations = Vec::new();
    let mut terminate = |runtime: &mut prebind::Runtime, generation| {
        generations.push(generation);
        runtime.call("terminate", json!({}))
    };
    assert_eq!(
        supervisor
            .with_idempotent_retry(&mut terminate)
            .unwrap_err()
            .kind(),
        ErrorKind::UnexpectedEof
    );
    assert_eq!(supervisor.generation(), 2);
    assert_eq!(
        supervisor
            .with_idempotent_retry(terminate)
            .unwrap_err()
            .kind(),
        ErrorKind::WouldBlock
    );
    assert_eq!(supervisor.generation(), 3);
    assert_eq!(generations, [1, 2, 3]);
    assert_eq!(
        supervisor
            .with_idempotent_retry(|_, _| -> io::Result<()> { panic!("breaker invoked operation") })
            .unwrap_err()
            .kind(),
        ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn disabled_automatic_restart_and_zero_cooldown_have_distinct_behavior() -> io::Result<()> {
    let source = fixture();
    let pin = prebind::digest(source)?;
    for max_restarts in [0, 1] {
        let mut supervisor = Supervisor::spawn(
            source,
            &pin,
            contract(),
            TIMEOUT,
            RestartPolicy {
                max_restarts,
                cooldown: Duration::ZERO,
            },
        )?;
        for generation in 1..=3 {
            let result = supervisor
                .with(|runtime, actual| {
                    assert_eq!(actual, generation);
                    runtime.call("terminate", json!({}))
                })
                .unwrap_err();
            if max_restarts == 0 {
                assert_eq!(result.kind(), ErrorKind::UnexpectedEof);
                assert_eq!(
                    supervisor.with(|_, _| Ok(())).unwrap_err().kind(),
                    ErrorKind::BrokenPipe
                );
                supervisor.restart()?;
            } else {
                assert_eq!(result.kind(), ErrorKind::UnexpectedEof);
            }
        }
    }
    Ok(())
}

#[test]
fn bounded_session_churn_resets_state_and_reaps_each_child() -> io::Result<()> {
    const GENERATIONS: u64 = 16;
    const CALLS: u32 = 64;
    let source = fixture();
    let mut supervisor = Supervisor::spawn(
        source,
        &prebind::digest(source)?,
        contract(),
        TIMEOUT,
        RestartPolicy {
            max_restarts: (GENERATIONS - 1) as u32,
            cooldown: Duration::from_secs(60),
        },
    )?;
    let mut invoked = 0;
    for generation in 1..=GENERATIONS {
        let (metrics, [increment, terminate], pid) = supervisor.with(|runtime, actual| {
            assert_eq!(actual, generation);
            Ok((
                runtime.observe(),
                runtime.bind(contract(), ["increment", "terminate"])?,
                runtime.provider_pid().expect("fixture is running"),
            ))
        })?;
        assert!(metrics.methods().is_empty());
        #[cfg(target_os = "linux")]
        let process = Path::new("/proc").join(pid.to_string());
        #[cfg(target_os = "linux")]
        assert!(process.try_exists()?);
        for expected in 1..=CALLS {
            let counter = supervisor.with(|runtime, actual| {
                invoked += 1;
                assert_eq!(actual, generation);
                assert_eq!(runtime.provider_pid(), Some(pid));
                runtime.call_typed::<u32>(increment, (1u32,))
            })?;
            assert_eq!(counter, expected);
        }
        let error = supervisor
            .with(|runtime, actual| {
                invoked += 1;
                assert_eq!(actual, generation);
                runtime.call_typed::<()>(terminate, ())
            })
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
        assert_eq!(supervisor.generation(), generation);
        assert!(!supervisor.health());
        assert_eq!(invoked, generation * (u64::from(CALLS) + 1));
        let snapshot = metrics.snapshot();
        assert_eq!(
            (snapshot.completed, snapshot.failed, snapshot.in_flight),
            (u64::from(CALLS), 1, 0)
        );
        assert!(snapshot.request_bytes > 0 && snapshot.response_bytes > 0);
        let methods = metrics.methods();
        assert_eq!(methods["increment"].completed, u64::from(CALLS));
        assert_eq!(
            methods["increment"].latency_buckets.iter().sum::<u64>(),
            u64::from(CALLS)
        );
        assert_eq!(methods["terminate"].failed, 1);
        assert_eq!(methods["terminate"].latency_buckets.iter().sum::<u64>(), 1);
        #[cfg(target_os = "linux")]
        assert!(!process.try_exists()?, "fixture child {pid} was not reaped");
    }
    let error = supervisor
        .with(|_, _| -> io::Result<()> { panic!("exhausted budget invoked the operation") })
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
    Ok(())
}
