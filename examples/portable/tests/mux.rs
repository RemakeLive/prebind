#![forbid(unsafe_code)]

#[allow(dead_code)]
#[path = "../src/bin/prebind-mux-fixture.rs"]
mod fixture;

use std::fs;
use std::future::Future;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake};
use std::thread;
use std::time::{Duration, Instant};

use prebind::mux::{CallOptions, Config, Pending, Pool, Priority};

const FIXTURE: &str = env!("CARGO_BIN_EXE_prebind-mux-fixture");

struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn spawn(&self, name: &str, config: Config) -> io::Result<Pool> {
        let provider = self.path(&format!("{name}{}", std::env::consts::EXE_SUFFIX));
        fs::copy(FIXTURE, &provider)?;
        Pool::spawn(&provider, &prebind::digest(&provider)?, config)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn gated(&self, pool: &Pool, name: &str, options: CallOptions) -> Pending<u32> {
        pool.submit(
            "gated",
            (
                self.path(name).to_str().unwrap(),
                self.path(&format!("{name}.started")).to_str().unwrap(),
                1u64,
            ),
            options,
        )
        .unwrap()
    }

    fn await_start(&self, name: &str) {
        wait_file(&self.path(&format!("{name}.started")));
    }

    fn release(&self, name: &str) {
        fs::write(self.path(name), []).unwrap();
    }
}

fn wait_file(path: &Path) {
    let end = Instant::now() + Duration::from_secs(4);
    while !path.is_file() && Instant::now() < end {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(path.is_file(), "missing {}", path.display());
}

#[test]
fn out_of_order_replies_in_one_process_with_generated_and_future_calls() -> io::Result<()> {
    let sandbox = Sandbox::new();
    let pool = sandbox.spawn("mux", Config::default())?;
    let mut math = fixture::math::MathClient::resolve(pool.runtime()?)?;
    let pid = math.identity()?;
    let slow = sandbox.gated(&pool, "slow", CallOptions::default());
    sandbox.await_start("slow");
    let fast = sandbox.gated(&pool, "fast", CallOptions::default());
    sandbox.release("fast");
    assert_eq!(block_on(fast)?, pid);
    assert!(!sandbox.path("slow").exists());
    assert_eq!(math.add_many(vec![(1, 2), (3, 4)])?, [3, 7]);
    assert_eq!(
        math.fail().unwrap_err().to_string(),
        "ordinary fixture error"
    );
    assert_eq!(math.add(10, 20)?, 30);
    sandbox.release("slow");
    assert_eq!(slow.wait()?, pid);
    assert_eq!(pool.stats().completed, 5);
    assert_eq!(pool.stats().failed, 1);
    assert_eq!(pool.stats().in_flight, 0);
    assert!(pool.stats().bytes_sent > 0 && pool.stats().bytes_received > 0);
    Ok(())
}

struct WakeThread(thread::Thread);
impl Wake for WakeThread {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Arc::new(WakeThread(thread::current())).into();
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        thread::park();
    }
}

#[test]
fn correlates_replies_under_contended_submissions_and_pins_exclusive_fifo() -> io::Result<()> {
    let sandbox = Sandbox::new();
    let pool = sandbox.spawn(
        "mux",
        Config {
            processes: 2,
            queue: 64,
            ..Config::default()
        },
    )?;
    let pid = pool
        .submit::<u32>("identity", (), CallOptions::default())?
        .wait()?;
    let first = pool.submit::<u32>("identity", (), CallOptions::default())?;
    let second = pool.submit::<u32>(
        "identity",
        (),
        CallOptions {
            priority: Priority::Interactive,
            ..Default::default()
        },
    )?;
    let a = sandbox.gated(&pool, "a", CallOptions::default());
    let b = sandbox.gated(&pool, "b", CallOptions::default());
    sandbox.release("a");
    sandbox.release("b");
    assert_ne!(a.wait()?, b.wait()?);
    assert_eq!(second.wait()?, pid + 2);
    assert_eq!(first.wait()?, pid + 1);
    thread::scope(|scope| {
        let pool = &pool;
        for writer in 0..8u64 {
            scope.spawn(move || {
                for batch in 0..8u64 {
                    let jobs = (0..8u64)
                        .map(|input| {
                            let value = writer * 100 + batch * 10 + input;
                            (
                                value,
                                pool.submit::<u64>("add", (value, 1u64), CallOptions::default())
                                    .unwrap(),
                            )
                        })
                        .collect::<Vec<_>>();
                    for (value, job) in jobs.into_iter().rev() {
                        assert_eq!(job.wait().unwrap(), value + 1);
                    }
                }
            });
        }
    });
    assert_eq!(pool.stats().completed, 517);
    assert!(pool
        .submit::<String>("add", (1u64, 2u64), CallOptions::default())
        .is_err());
    assert!(pool
        .submit::<u64>("add", (1u64, "wrong"), CallOptions::default())
        .is_err());
    Ok(())
}

#[test]
fn priority_is_fair_and_backpressure_does_not_close_the_pool() -> io::Result<()> {
    let sandbox = Sandbox::new();
    let pool = sandbox.spawn(
        "single-worker",
        Config {
            queue: 2,
            ..Config::default()
        },
    )?;
    let initial = sandbox.gated(&pool, "initial", CallOptions::default());
    sandbox.await_start("initial");
    let normal = sandbox.gated(&pool, "normal", CallOptions::default());
    let interactive = CallOptions {
        priority: Priority::Interactive,
        ..Default::default()
    };
    let high = sandbox.gated(&pool, "high", interactive);
    assert_eq!(
        pool.submit::<u64>("add", (1u64, 2u64), interactive)
            .err()
            .unwrap()
            .kind(),
        ErrorKind::WouldBlock
    );
    sandbox.release("initial");
    initial.wait()?;
    sandbox.await_start("high");
    assert!(!sandbox.path("normal.started").exists());
    let next = sandbox.gated(&pool, "next", interactive);
    sandbox.release("high");
    high.wait()?;
    sandbox.await_start("next");
    let last = sandbox.gated(&pool, "last", interactive);
    sandbox.release("next");
    next.wait()?;
    sandbox.await_start("last");
    let behind = sandbox.gated(&pool, "behind", interactive);
    sandbox.release("last");
    last.wait()?;
    sandbox.await_start("normal");
    assert!(!sandbox.path("behind.started").exists());
    sandbox.release("normal");
    sandbox.release("behind");
    normal.wait()?;
    behind.wait()?;
    assert_eq!(pool.stats().queue_high_water, 2);
    Ok(())
}

#[test]
fn cancels_one_job_cooperatively_on_request_and_drop() -> io::Result<()> {
    let sandbox = Sandbox::new();
    let pool = sandbox.spawn("mux", Config::default())?;
    let first = sandbox.gated(&pool, "first", CallOptions::default());
    let second = sandbox.gated(&pool, "second", CallOptions::default());
    sandbox.await_start("first");
    sandbox.await_start("second");
    assert!(first.cancel());
    assert!(!first.cancel());
    assert_eq!(first.wait().unwrap_err().kind(), ErrorKind::Interrupted);
    wait_file(&sandbox.path("first.cancelled"));
    assert!(!sandbox.path("second.cancelled").exists());
    drop(second);
    wait_file(&sandbox.path("second.cancelled"));
    assert_eq!(
        pool.submit::<u64>("add", (2u64, 3u64), CallOptions::default())?
            .wait()?,
        5
    );
    assert_eq!(pool.stats().cancelled, 2);
    Ok(())
}

#[test]
fn queued_deadline_is_local_and_inflight_deadline_reaps_the_stuck_child() -> io::Result<()> {
    let sandbox = Sandbox::new();
    let pool = sandbox.spawn("single-worker", Config::default())?;
    let busy = sandbox.gated(&pool, "busy", CallOptions::default());
    sandbox.await_start("busy");
    let soon = CallOptions {
        timeout: Some(Duration::from_millis(350)),
        ..Default::default()
    };
    let queued = sandbox.gated(&pool, "queued", soon);
    assert_eq!(queued.wait().unwrap_err().kind(), ErrorKind::TimedOut);
    assert!(!sandbox.path("queued.started").exists());
    sandbox.release("busy");
    busy.wait()?;
    let hung = pool.submit::<()>("hang", (sandbox.path("pid").to_str().unwrap(),), soon)?;
    wait_file(&sandbox.path("pid"));
    assert_eq!(hung.wait().unwrap_err().kind(), ErrorKind::TimedOut);
    drop(pool);
    #[cfg(target_os = "linux")]
    assert!(!Path::new("/proc")
        .join(fs::read_to_string(sandbox.path("pid"))?)
        .exists());
    Ok(())
}

#[test]
fn rejects_legacy_and_bad_negotiation_and_poisons_bad_ids_and_frames() -> io::Result<()> {
    let sandbox = Sandbox::new();
    for case in ["legacy", "bad-cap"] {
        assert_eq!(
            sandbox.spawn(case, Config::default()).err().unwrap().kind(),
            ErrorKind::InvalidData
        );
    }
    for case in ["bad-id", "bad-size"] {
        let pool = sandbox.spawn(case, Config::default())?;
        let err = pool
            .submit::<u32>("identity", (), CallOptions::default())?
            .wait()
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData, "{case}: {err}");
        assert!(
            err.to_string().contains(if case == "bad-id" {
                "unexpected or duplicate mux reply ID"
            } else {
                "invalid frame length"
            }),
            "{case}: {err}"
        );
        assert_eq!(
            pool.submit::<u32>("identity", (), CallOptions::default())
                .err()
                .unwrap()
                .kind(),
            ErrorKind::BrokenPipe
        );
    }
    let legacy = sandbox.path(&format!("legacy{}", std::env::consts::EXE_SUFFIX));
    let runtime =
        prebind::Runtime::spawn(&legacy, &prebind::digest(&legacy)?, Duration::from_secs(4))?;
    assert_eq!(fixture::math::MathClient::resolve(runtime)?.add(2, 3)?, 5);
    Ok(())
}
