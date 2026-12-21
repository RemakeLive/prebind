use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::{Contract, Runtime, Type};

/// Limits automatic restart attempts after the pinned provider stops.
#[derive(Clone, Copy, Debug)]
pub struct RestartPolicy {
    /// Attempts per budget, including failed pin or handshake checks. Zero disables automatic restarts.
    pub max_restarts: u32,
    /// When the budget is exhausted, wait this long after the last attempt ends.
    pub cooldown: Duration,
}

/// A pinned process session with bounded recovery between calls, never during a call.
pub struct Supervisor {
    runtime: Option<Runtime>,
    path: PathBuf,
    pin: String,
    required: Contract,
    timeout: Duration,
    policy: RestartPolicy,
    address_space: Option<u64>,
    generation: u64,
    attempts: u32,
    last_attempt: Option<Instant>,
}

impl Supervisor {
    /// Verify the executable pin and require the supplied wire contract before returning.
    pub fn spawn(
        path: &Path,
        pin: &str,
        required: Contract,
        timeout: Duration,
        policy: RestartPolicy,
    ) -> io::Result<Self> {
        Self::spawn_inner(path, pin, required, timeout, policy, None)
    }

    /// Launch the pinned provider and every replacement through Linux `/usr/bin/prlimit`
    /// with equal soft and hard virtual address-space limits. This is not a sandbox.
    /// Zero and the unlimited sentinel are invalid limits. Non-Linux hosts do not
    /// support address-space limits.
    pub fn spawn_limited(
        path: &Path,
        pin: &str,
        required: Contract,
        timeout: Duration,
        policy: RestartPolicy,
        address_space_bytes: u64,
    ) -> io::Result<Self> {
        Self::spawn_inner(
            path,
            pin,
            required,
            timeout,
            policy,
            Some(address_space_bytes),
        )
    }

    fn spawn_inner(
        path: &Path,
        pin: &str,
        mut required: Contract,
        timeout: Duration,
        policy: RestartPolicy,
        address_space: Option<u64>,
    ) -> io::Result<Self> {
        required.normalize()?;
        let path = if path.is_absolute() {
            path.into()
        } else {
            std::env::current_dir()?.join(path)
        };
        let runtime = Runtime::spawn_with_limit(&path, pin, timeout, address_space)?;
        runtime.require(required.clone())?;
        Ok(Self {
            runtime: Some(runtime),
            path,
            pin: pin.into(),
            required,
            timeout,
            policy,
            address_space,
            generation: 1,
            attempts: 0,
            last_attempt: None,
        })
    }

    /// Check whether the current child is still alive without starting a new child.
    pub fn health(&mut self) -> bool {
        self.runtime
            .as_mut()
            .and_then(Runtime::provider_pid)
            .is_some()
    }

    /// Call a trusted, explicitly chosen zero-argument Unit method on the current session.
    /// Uses the regular call deadline, without restarting the provider or retrying the call.
    pub fn heartbeat(&mut self, method: &str) -> io::Result<()> {
        let runtime = self.runtime.as_mut().ok_or(ErrorKind::BrokenPipe)?;
        if !runtime
            .contract()
            .method(method)
            .is_some_and(|method| method.params.is_empty() && method.output == Type::Unit)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "heartbeat requires an advertised method with no parameters and a Unit result",
            ));
        }
        runtime.call(method, crate::json!({})).map(|_| ())
    }

    /// Retry the operation once if it returned a connection error and the provider is no
    /// longer running, subject to the automatic restart policy.
    ///
    /// Use only stateless, repeatable operations. Do not perform side effects outside
    /// the operation or reuse handles from a previous session.
    pub fn with_idempotent_retry<T>(
        &mut self,
        mut operation: impl FnMut(&mut Runtime, u64) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut invoked = false;
        let result = self.with(|runtime, generation| {
            invoked = true;
            operation(runtime, generation)
        });
        if invoked
            && self.policy.max_restarts > 0
            && result.as_ref().is_err_and(|error| {
                matches!(
                    error.kind(),
                    ErrorKind::UnexpectedEof
                        | ErrorKind::BrokenPipe
                        | ErrorKind::ConnectionReset
                        | ErrorKind::TimedOut
                        | ErrorKind::ConnectionAborted
                )
            })
            && !self.health()
        {
            self.with(operation)
        } else {
            result
        }
    }

    /// Token for the last successful session. Do not reuse handles across generations.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Run the operation at most once. A call that loses its provider is never replayed.
    pub fn with<T>(&mut self, f: impl FnOnce(&mut Runtime, u64) -> io::Result<T>) -> io::Result<T> {
        if !self.health() {
            if self.policy.max_restarts == 0 {
                return Err(io::Error::new(
                    ErrorKind::BrokenPipe,
                    "provider stopped; automatic restart is disabled",
                ));
            }
            if self.attempts >= self.policy.max_restarts {
                if self
                    .last_attempt
                    .is_some_and(|time| time.elapsed() < self.policy.cooldown)
                {
                    return Err(io::Error::new(
                        ErrorKind::WouldBlock,
                        "provider restart budget exhausted; cooling down",
                    ));
                }
                self.attempts = 0;
            }
            self.attempts += 1;
            let result = self.replace();
            self.last_attempt = Some(Instant::now());
            result?;
        }
        f(
            self.runtime.as_mut().expect("live runtime"),
            self.generation,
        )
    }

    /// Replace the current session, bypassing the automatic budget. On success the
    /// automatic budget resets; on failure there is no live session or new generation.
    pub fn restart(&mut self) -> io::Result<()> {
        self.replace()?;
        self.attempts = 0;
        self.last_attempt = None;
        Ok(())
    }

    fn replace(&mut self) -> io::Result<()> {
        let generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| io::Error::other("provider generation exhausted"))?;
        drop(self.runtime.take());
        let runtime =
            Runtime::spawn_with_limit(&self.path, &self.pin, self.timeout, self.address_space)?;
        runtime.require(self.required.clone())?;
        self.runtime = Some(runtime);
        self.generation = generation;
        Ok(())
    }
}
