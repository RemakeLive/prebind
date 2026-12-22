use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::time::Duration;

use serde::{de::DeserializeOwned, Serialize};

use crate::binary::{self, BinaryTransport};
use crate::contract::{accepts_fields, invalid, Method};
use crate::process::{self, Remote};
use crate::transport::{self, Packet, Reply, Request, PROTOCOL};
use crate::{Contract, Result, RuntimeMetrics, Service, Value};

#[cfg(all(windows, feature = "windows-isolation"))]
mod windows;

/// A synchronous, single-request client. A remote transport is closed on protocol
/// failure or timeout; a provider's ordinary per-call errors keep it usable.
pub struct Runtime {
    contract: Contract,
    backend: Backend,
    request: Vec<u8>,
    reply: Vec<u8>,
    metrics: Option<RuntimeMetrics>,
    #[cfg(all(windows, feature = "windows-isolation"))]
    isolation: Option<Box<windows::Isolation>>,
}

enum Backend {
    Local(Box<dyn Service>),
    InvalidLocal(io::Error),
    Remote(Remote<RuntimeMetrics>),
    Binary(Box<dyn BinaryTransport>),
    #[cfg(feature = "mux")]
    Multiplexed(Box<dyn BinaryTransport>),
    Closed,
}

impl Runtime {
    fn new(contract: Contract, backend: Backend) -> Self {
        Self {
            contract,
            backend,
            request: Vec::new(),
            reply: Vec::new(),
            metrics: None,
            #[cfg(all(windows, feature = "windows-isolation"))]
            isolation: None,
        }
    }

    /// Dispatches on the caller's thread without a subprocess. For no
    /// serialization or validation overhead at all, call the provider trait directly.
    pub fn local(service: impl Service + 'static) -> Self {
        let mut contract = service.contract();
        let backend = match contract.normalize() {
            Ok(()) => Backend::Local(Box::new(service)),
            Err(error) => Backend::InvalidLocal(error),
        };
        Self::new(contract, backend)
    }

    /// Runs an explicitly selected executable with the caller's OS permissions.
    /// Trust the executable and its dependencies, and keep them in immutable,
    /// private locations between hashing and launch. This is not a sandbox.
    /// The timeout applies separately to the handshake and each call's pipe I/O.
    pub fn spawn(path: &Path, pin: &str, timeout: Duration) -> Result<Self> {
        Self::spawn_with_limit(path, pin, timeout, None)
    }

    /// Start a pinned provider with OS isolation; never falls back to direct execution.
    ///
    /// On Linux this uses `/usr/bin/bwrap` with no resource quotas.
    /// The provider gets an empty environment, no host network, read-only
    /// system libraries and `/usr`, a minimal `/dev`, and a private `/tmp`.
    /// Keep the pinned executable in a trusted location between verification
    /// and launch.
    ///
    /// With the `windows-isolation` feature on Windows, a staged copy of the
    /// executable runs in a capability-free AppContainer with an empty
    /// environment and a kill-on-close job limited to one process and
    /// 512 MiB of process commit. Use a standalone `.exe` needing no adjacent DLLs.
    /// Other targets and Windows builds without the feature return `Unsupported`.
    pub fn spawn_isolated(path: &Path, pin: &str, timeout: Duration) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            process::check_timeout(timeout)?;
            let path = process::verified_path(path, pin)?;
            let mut command = std::process::Command::new("/usr/bin/bwrap");
            command.env_clear().args([
                "--unshare-all",
                "--die-with-parent",
                "--new-session",
                "--cap-drop",
                "ALL",
                "--clearenv",
                "--ro-bind",
                "/usr",
                "/usr",
            ]);
            for directory in ["/lib", "/lib64"] {
                if Path::new(directory).is_dir() {
                    command.args(["--ro-bind", directory, directory]);
                }
            }
            command
                .args([
                    "--dev",
                    "/dev",
                    "--tmpfs",
                    "/tmp",
                    "--chdir",
                    "/tmp",
                    "--ro-bind",
                ])
                .arg(&path)
                .args(["/provider", "--", "/provider"]);
            let child = process::spawn_piped(&mut command).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("could not start /usr/bin/bwrap: {error}"),
                )
            })?;
            let remote = Remote::from_child(child, timeout)?;
            Self::from_remote(remote).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("isolated provider handshake failed: {error}"),
                )
            })
        }
        #[cfg(all(windows, feature = "windows-isolation"))]
        {
            process::check_timeout(timeout)?;
            let path = process::verified_path(path, pin)?;
            let (isolation, output, input) = windows::launch(&path, pin)?;
            let remote = Remote::from_io(output, input, None, timeout)?;
            let mut runtime = Self::from_remote(remote)?;
            runtime.isolation = Some(Box::new(isolation));
            Ok(runtime)
        }
        #[cfg(not(any(target_os = "linux", all(windows, feature = "windows-isolation"))))]
        {
            let _ = (path, pin, timeout);
            Err(ErrorKind::Unsupported.into())
        }
    }

    pub(crate) fn spawn_with_limit(
        path: &Path,
        pin: &str,
        timeout: Duration,
        address_space: Option<u64>,
    ) -> Result<Self> {
        Self::from_remote(Remote::spawn(path, pin, timeout, address_space)?)
    }

    fn from_remote(mut remote: Remote<RuntimeMetrics>) -> Result<Self> {
        let result = (|| {
            let Reply::Hello {
                protocol: PROTOCOL,
                mut contract,
            } = remote.receive()?.json()?
            else {
                return Err(invalid("expected a supported protocol hello"));
            };
            contract.normalize()?;
            Ok(contract)
        })();
        match result {
            Ok(contract) => Ok(Self::new(contract, Backend::Remote(remote))),
            Err(e) => {
                remote.stop(false);
                Err(e)
            }
        }
    }

    /// The negotiated contract, including any methods not in the typed client.
    pub fn contract(&self) -> &Contract {
        &self.contract
    }

    /// Enable opt-in observation and return a handle that can be sampled from another thread.
    /// Observes dispatched calls, not handshake or rejected local argument validation.
    /// Pipe byte counts are available only for a standard process runtime.
    pub fn observe(&mut self) -> RuntimeMetrics {
        self.metrics
            .get_or_insert_with(|| RuntimeMetrics::new(&self.contract))
            .clone()
    }

    pub fn metrics(&self) -> Option<crate::RuntimeSnapshot> {
        self.metrics.as_ref().map(RuntimeMetrics::snapshot)
    }

    /// OS child process ID if a standard process provider has not exited.
    /// For isolated sessions this is the Bubblewrap launcher PID on Linux
    /// and the AppContainer provider PID on Windows.
    pub fn provider_pid(&mut self) -> Option<u32> {
        #[cfg(all(windows, feature = "windows-isolation"))]
        if let Some(isolation) = &self.isolation {
            let pid = isolation.pid();
            if pid.is_none() {
                self.isolation = None;
            }
            return pid;
        }
        match &mut self.backend {
            Backend::Remote(remote) => {
                let child = remote.child.as_mut()?;
                matches!(child.try_wait(), Ok(None)).then(|| child.id())
            }
            _ => None,
        }
    }

    /// Verify identity and all required method signatures; extra methods are permitted.
    pub fn require(&self, required: Contract) -> Result<()> {
        if let Backend::InvalidLocal(error) = &self.backend {
            return Err(invalid(error.to_string()));
        }
        self.contract.require(required)
    }

    /// Use the typed protocol with a caller-supplied synchronous transport.
    /// Dynamic JSON calls are not supported. Deadline and lifecycle policy
    /// belong to the transport; malformed replies close this runtime.
    pub fn from_transport(
        mut contract: Contract,
        transport: impl BinaryTransport + 'static,
    ) -> Result<Self> {
        contract.normalize()?;
        Ok(Self::new(contract, Backend::Binary(Box::new(transport))))
    }

    #[cfg(feature = "mux")]
    pub(crate) fn from_mux(contract: Contract, transport: impl BinaryTransport + 'static) -> Self {
        Self::new(contract, Backend::Multiplexed(Box::new(transport)))
    }

    #[doc(hidden)]
    pub fn bind<const N: usize>(&self, required: Contract, names: [&str; N]) -> Result<[u32; N]> {
        self.require(required)?;
        let mut ids = [0; N];
        for (i, name) in names.into_iter().enumerate() {
            let index = self
                .contract
                .methods
                .binary_search_by(|method| method.name.as_str().cmp(name))
                .map_err(|_| invalid(format!("unknown typed method: {name}")))?;
            ids[i] = u32::try_from(index).map_err(|_| invalid("too many typed methods"))?;
        }
        Ok(ids)
    }

    #[doc(hidden)]
    pub fn supports_binary(&self) -> bool {
        match &self.backend {
            Backend::Local(service) => service.supports_binary(),
            _ => true,
        }
    }

    #[doc(hidden)]
    pub fn call_typed<R: DeserializeOwned>(&mut self, id: u32, args: impl Serialize) -> Result<R> {
        self.exchange_typed(id, false, &args, binary::decode)
    }

    #[doc(hidden)]
    pub fn call_string_into(
        &mut self,
        id: u32,
        args: impl Serialize,
        output: &mut String,
    ) -> Result<()> {
        self.exchange_typed(id, false, &args, |payload| {
            binary::string_into(payload, output)
        })
    }

    #[doc(hidden)]
    pub fn call_bytes_into(
        &mut self,
        id: u32,
        args: impl Serialize,
        output: &mut crate::Bytes,
    ) -> Result<()> {
        self.exchange_typed(id, false, &args, |payload| {
            binary::bytes_into(payload, output)
        })
    }

    #[doc(hidden)]
    pub fn call_many<R: DeserializeOwned>(
        &mut self,
        id: u32,
        args: Vec<impl Serialize>,
    ) -> Result<Vec<R>> {
        binary::check_batch(args.len())?;
        self.exchange_typed(id, true, &args, binary::decode)
    }

    fn exchange_typed<R>(
        &mut self,
        id: u32,
        batch: bool,
        args: &impl Serialize,
        decode: impl FnOnce(&[u8]) -> Result<R>,
    ) -> Result<R> {
        if let Backend::Closed = self.backend {
            return Err(ErrorKind::BrokenPipe.into());
        }
        if let Backend::InvalidLocal(error) = &self.backend {
            return Err(invalid(error.to_string()));
        }
        let method = self
            .contract
            .methods
            .get(id as usize)
            .ok_or_else(|| invalid("unknown typed method ID"))?;
        binary::encode_request_into(&mut self.request, id, batch, args)?;
        let count = binary::validate_request(method, &self.request[5..], batch)?;
        let mut measured = self
            .metrics
            .as_ref()
            .map(|metrics| metrics.begin(&method.name));
        let result = match &mut self.backend {
            Backend::Local(service) => binary::dispatch_normalized_into(
                service.as_mut(),
                &self.contract,
                &self.request,
                &mut self.reply,
            ),
            Backend::Remote(remote) => exchange_frame(
                remote,
                true,
                &mut self.request,
                &mut self.reply,
                self.metrics.as_ref(),
            ),
            Backend::Binary(transport) => transport
                .exchange(&self.request)
                .map(|reply| self.reply = reply),
            #[cfg(feature = "mux")]
            Backend::Multiplexed(transport) => {
                self.reply = transport.exchange(&self.request)?;
                Ok(())
            }
            Backend::InvalidLocal(error) => return Err(invalid(error.to_string())),
            Backend::Closed => return Err(ErrorKind::BrokenPipe.into()),
        };
        let decoded =
            result.and_then(
                |()| match binary::validate_response(method, &self.reply, count)? {
                    Ok(payload) => decode(payload).map(Ok),
                    Err(error) => Ok(Err(error)),
                },
            );
        let result = match decoded {
            Ok(value) => value,
            Err(error) => {
                match &mut self.backend {
                    Backend::Remote(remote) => {
                        remote.stop(false);
                        #[cfg(all(windows, feature = "windows-isolation"))]
                        {
                            self.isolation = None;
                        }
                    }
                    Backend::Binary(_) => self.backend = Backend::Closed,
                    #[cfg(feature = "mux")]
                    Backend::Multiplexed(_) => self.backend = Backend::Closed,
                    _ => {}
                }
                Err(error)
            }
        };
        if let Some(call) = &mut measured {
            call.ok = result.is_ok();
        }
        result
    }

    /// Invoke a known method using an object with exactly its named arguments.
    pub fn call(&mut self, name: &str, args: Value) -> Result<Value> {
        if let Backend::InvalidLocal(error) = &self.backend {
            return Err(invalid(error.to_string()));
        }
        let typed_only = match &self.backend {
            Backend::Binary(_) => true,
            #[cfg(feature = "mux")]
            Backend::Multiplexed(_) => true,
            _ => false,
        };
        if typed_only {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "dynamic calls are not available on this transport",
            ));
        }
        let method = check_input(&self.contract, name, &args)?;
        match &mut self.backend {
            Backend::InvalidLocal(error) => Err(invalid(error.to_string())),
            Backend::Binary(_) => Err(ErrorKind::Unsupported.into()),
            #[cfg(feature = "mux")]
            Backend::Multiplexed(_) => Err(ErrorKind::Unsupported.into()),
            Backend::Closed => Err(ErrorKind::BrokenPipe.into()),
            Backend::Local(service) => {
                let mut measured = self
                    .metrics
                    .as_ref()
                    .map(|metrics| metrics.begin(&method.name));
                let result = service
                    .dispatch(name, args)
                    .and_then(|reply| check_output(method, reply));
                if let Some(call) = &mut measured {
                    call.ok = result.is_ok();
                }
                result
            }
            Backend::Remote(remote) => {
                transport::encode_into(
                    &mut self.request,
                    &Request::Call {
                        method: name.to_owned(),
                        args,
                    },
                )?;
                let mut measured = self
                    .metrics
                    .as_ref()
                    .map(|metrics| metrics.begin(&method.name));
                let reply = exchange_frame(
                    remote,
                    false,
                    &mut self.request,
                    &mut self.reply,
                    self.metrics.as_ref(),
                )
                .and_then(|()| transport::decode(&self.reply))
                .and_then(|reply| match reply {
                    Reply::Ok { value } => check_output(method, value).map(Ok),
                    Reply::Error { message } => Ok(Err(io::Error::other(message))),
                    Reply::Hello { .. } => Err(invalid("unexpected hello during call")),
                });
                let result = match reply {
                    Ok(value) => value,
                    Err(e) => {
                        remote.stop(false);
                        #[cfg(all(windows, feature = "windows-isolation"))]
                        {
                            self.isolation = None;
                        }
                        Err(e)
                    }
                };
                if let Some(call) = &mut measured {
                    call.ok = result.is_ok();
                }
                result
            }
        }
    }
}

fn exchange_frame(
    remote: &Remote<RuntimeMetrics>,
    binary: bool,
    request: &mut Vec<u8>,
    reply: &mut Vec<u8>,
    metrics: Option<&RuntimeMetrics>,
) -> Result<()> {
    let body = std::mem::take(request);
    let packet = if binary {
        Packet::Binary(body)
    } else {
        Packet::Json(body)
    };
    let (returned, used) = remote.exchange_reusing(packet, std::mem::take(reply), metrics)?;
    *request = used;
    let (body, typed) = match returned {
        Packet::Binary(body) => (body, true),
        Packet::Json(body) => (body, false),
    };
    *reply = body;
    if binary != typed {
        return Err(invalid(if binary {
            "expected a typed reply"
        } else {
            "expected a JSON frame"
        }));
    }
    Ok(())
}

fn check_input<'a>(contract: &'a Contract, name: &str, args: &Value) -> Result<&'a Method> {
    let method = contract.method(name).ok_or_else(|| {
        io::Error::new(ErrorKind::InvalidInput, format!("unknown method: {name}"))
    })?;
    if !accepts_fields(&method.params, args) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("invalid arguments for {name}"),
        ));
    }
    Ok(method)
}

fn check_output(method: &Method, value: Value) -> Result<Value> {
    if !method.output.accepts(&value) {
        return Err(invalid(format!("invalid result type for {}", method.name)));
    }
    Ok(value)
}

/// Serve a provider on standard input/output until clean request EOF.
/// The provider must keep stdout reserved for protocol bytes.
pub fn serve(service: impl Service) -> Result<()> {
    serve_io(service, io::stdin().lock(), io::stdout().lock())
}

/// Serve the same protocol on explicitly supplied streams.
pub fn serve_io(
    mut service: impl Service,
    mut reader: impl Read,
    mut writer: impl Write,
) -> Result<()> {
    let mut contract = service.contract();
    contract.normalize()?;
    let hello = Reply::Hello {
        protocol: PROTOCOL,
        contract: contract.clone(),
    };
    let mut response = Vec::new();
    let mut input = Vec::new();
    transport::encode_into(&mut response, &hello)?;
    process::write_frame(&mut writer, false, &response)?;
    while let Some(frame) = process::read(&mut reader, input)? {
        match frame {
            Packet::Binary(body) => {
                binary::dispatch_normalized_into(&mut service, &contract, &body, &mut response)?;
                process::write_frame(&mut writer, true, &response)?;
                input = body;
            }
            Packet::Json(body) => {
                let Request::Call { method, args } = transport::decode(&body)?;
                let result = check_input(&contract, &method, &args).and_then(|signature| {
                    check_output(signature, service.dispatch(&method, args)?)
                });
                let reply = match result {
                    Ok(value) => Reply::Ok { value },
                    Err(error) => Reply::Error {
                        message: error.to_string(),
                    },
                };
                transport::encode_into(&mut response, &reply).or_else(|_| {
                    transport::encode_into(
                        &mut response,
                        &Reply::Error {
                            message: "reply exceeds frame limit".into(),
                        },
                    )
                })?;
                process::write_frame(&mut writer, false, &response)?;
                input = body;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Field, Type};

    struct Echo;

    impl Service for Echo {
        fn contract(&self) -> Contract {
            Contract {
                name: "echo".into(),
                version: 1,
                methods: vec![Method {
                    name: "echo".into(),
                    params: vec![Field {
                        name: "text".into(),
                        ty: Type::String,
                    }],
                    output: Type::String,
                }],
            }
        }

        fn dispatch(&mut self, _: &str, args: Value) -> Result<Value> {
            Ok(args["text"].clone())
        }

        fn supports_binary(&self) -> bool {
            true
        }

        fn dispatch_typed_into(
            &mut self,
            _: &str,
            request: binary::BinaryRequest<'_>,
            response: &mut Vec<u8>,
        ) -> Result<()> {
            let (text,): (String,) = request.decode()?;
            binary::finish_into(
                response,
                if text == "fail" {
                    Err(io::Error::other("test error"))
                } else {
                    Ok(text)
                },
            )
        }
    }

    #[test]
    fn reuses_local_frame_allocations_after_short_calls_and_errors() -> Result<()> {
        let mut rt = Runtime::local(Echo);
        let long = "abcdefgh".repeat(4096);
        let mut output = String::new();
        rt.call_string_into(0, (long.as_str(),), &mut output)?;
        assert_eq!(output, long);
        let request = rt.request.as_ptr();
        let reply = rt.reply.as_ptr();
        let output_ptr = output.as_ptr();
        rt.call_string_into(0, ("abc",), &mut output)?;
        assert_eq!(output, "abc");
        assert_eq!(rt.request, [0, 0, 0, 0, 0, 0x91, 0xa3, b'a', b'b', b'c']);
        assert_eq!(rt.reply, b"\x00\xa3abc");
        assert_eq!(
            rt.call_string_into(0, ("fail",), &mut output)
                .unwrap_err()
                .to_string(),
            "test error"
        );
        assert_eq!(rt.reply, b"\x01test error");
        assert_eq!(output, "abc");
        assert!(rt
            .call_string_into(0, (&"a".repeat(crate::MAX_FRAME),), &mut output)
            .is_err());
        assert_eq!(output, "abc");
        rt.call_string_into(0, ("z",), &mut output)?;
        assert_eq!(output, "z");
        assert_eq!(rt.request.as_ptr(), request);
        assert_eq!(rt.reply.as_ptr(), reply);
        assert_eq!(output.as_ptr(), output_ptr);
        Ok(())
    }

    #[test]
    fn reuses_provider_reply_storage_for_typed_and_json_frames() -> Result<()> {
        #[derive(Default)]
        struct Capture {
            bytes: Vec<u8>,
            buffers: Vec<*const u8>,
        }

        impl Write for Capture {
            fn write(&mut self, value: &[u8]) -> Result<usize> {
                self.buffers.push(value.as_ptr());
                self.bytes.write(value)
            }

            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
        }

        let mut input = Vec::new();
        let mut buffer = Vec::new();
        let long = "x".repeat(32 * 1024);
        binary::encode_request_into(&mut buffer, 0, false, &(&long,))?;
        process::write_frame(&mut input, true, &buffer)?;
        transport::encode_into(
            &mut buffer,
            &Request::Call {
                method: "echo".into(),
                args: crate::json!({"text": "small"}),
            },
        )?;
        process::write_frame(&mut input, false, &buffer)?;
        binary::encode_request_into(&mut buffer, 0, false, &("fail",))?;
        process::write_frame(&mut input, true, &buffer)?;
        binary::encode_request_into(&mut buffer, 0, false, &("z",))?;
        process::write_frame(&mut input, true, &buffer)?;
        let mut writer = Capture::default();
        serve_io(Echo, input.as_slice(), &mut writer)?;
        let buffers: Vec<_> = writer.buffers.into_iter().skip(3).step_by(2).collect();
        assert_eq!(buffers.len(), 4);
        assert!(buffers.iter().all(|ptr| *ptr == buffers[0]));

        let mut reader = writer.bytes.as_slice();
        assert!(matches!(
            process::read(&mut reader, Vec::new())?,
            Some(Packet::Json(_))
        ));
        let Some(Packet::Binary(warm)) = process::read(&mut reader, Vec::new())? else {
            panic!("typed reply")
        };
        let warmed_at = warm.as_ptr();
        assert_eq!(&warm[4..], long.as_bytes());
        let Some(Packet::Json(json)) = process::read(&mut reader, warm)? else {
            panic!("JSON reply")
        };
        assert_eq!(warmed_at, json.as_ptr());
        assert!(matches!(transport::decode(&json)?, Reply::Ok { value } if value == "small"));
        let Some(Packet::Binary(error)) = process::read(&mut reader, json)? else {
            panic!("typed error")
        };
        assert_eq!(error, b"\x01test error");
        let Some(Packet::Binary(last)) = process::read(&mut reader, error)? else {
            panic!("typed reply")
        };
        assert_eq!(last, b"\x00\xa1z");
        assert!(reader.is_empty());
        Ok(())
    }
}
