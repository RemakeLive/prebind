use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::time::Duration;

use serde::{de::DeserializeOwned, Serialize};

use crate::binary::{self, BinaryTransport};
use crate::contract::{accepts_fields, invalid, Method};
use crate::process::Remote;
use crate::transport::{self, Packet, Reply, Request, PROTOCOL};
use crate::{Contract, Result, Service, Value};

/// A synchronous, single-request client. A remote transport is closed on protocol
/// failure or timeout; a provider's ordinary per-call errors keep it usable.
pub struct Runtime {
    contract: Contract,
    backend: Backend,
}

enum Backend {
    Local(Box<dyn Service>),
    InvalidLocal(io::Error),
    Remote(Remote),
    Binary(Box<dyn BinaryTransport>),
    Closed,
}

impl Runtime {
    /// Dispatches on the caller's thread without a subprocess. For no
    /// serialization or validation overhead at all, call the provider trait directly.
    pub fn local(service: impl Service + 'static) -> Self {
        let mut contract = service.contract();
        let backend = match contract.normalize() {
            Ok(()) => Backend::Local(Box::new(service)),
            Err(error) => Backend::InvalidLocal(error),
        };
        Self { contract, backend }
    }

    /// Runs an explicitly selected executable with the caller's OS permissions.
    /// Trust the executable and its dependencies, and keep them in immutable,
    /// private locations between hashing and launch. This is not a sandbox.
    /// The timeout applies separately to the handshake and each call's pipe I/O.
    pub fn spawn(path: &Path, pin: &str, timeout: Duration) -> Result<Self> {
        let mut remote = Remote::spawn(path, pin, timeout)?;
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
            Ok(contract) => Ok(Self {
                contract,
                backend: Backend::Remote(remote),
            }),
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
        Ok(Self {
            contract,
            backend: Backend::Binary(Box::new(transport)),
        })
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
        self.exchange_typed(id, false, &args)
    }

    #[doc(hidden)]
    pub fn call_many<R: DeserializeOwned>(
        &mut self,
        id: u32,
        args: Vec<impl Serialize>,
    ) -> Result<Vec<R>> {
        binary::check_batch(args.len())?;
        self.exchange_typed(id, true, &args)
    }

    fn exchange_typed<R: DeserializeOwned>(
        &mut self,
        id: u32,
        batch: bool,
        args: &impl Serialize,
    ) -> Result<R> {
        if let Backend::Closed = self.backend {
            return Err(ErrorKind::BrokenPipe.into());
        }
        let method = self
            .contract
            .methods
            .get(id as usize)
            .ok_or_else(|| invalid("unknown typed method ID"))?;
        let body = binary::encode_request(id, batch, args)?;
        let count = binary::validate_request(method, &body[5..], batch)?;
        let reply = match &mut self.backend {
            Backend::Local(service) => {
                binary::dispatch_normalized(service.as_mut(), &self.contract, &body)
            }
            Backend::Remote(remote) => {
                remote
                    .exchange(Packet::Binary(body))
                    .and_then(|packet| match packet {
                        Packet::Binary(reply) => Ok(reply),
                        Packet::Json(_) => Err(invalid("expected a typed reply")),
                    })
            }
            Backend::Binary(transport) => transport.exchange(&body),
            Backend::InvalidLocal(error) => return Err(invalid(error.to_string())),
            Backend::Closed => return Err(ErrorKind::BrokenPipe.into()),
        };
        let decoded =
            reply.and_then(
                |reply| match binary::validate_response(method, &reply, count)? {
                    Ok(payload) => binary::decode(payload).map(Ok),
                    Err(error) => Ok(Err(error)),
                },
            );
        match decoded {
            Ok(value) => value,
            Err(error) => {
                match &mut self.backend {
                    Backend::Remote(remote) => remote.stop(false),
                    Backend::Binary(_) => self.backend = Backend::Closed,
                    _ => {}
                }
                Err(error)
            }
        }
    }

    /// Invoke a known method using an object with exactly its named arguments.
    pub fn call(&mut self, name: &str, args: Value) -> Result<Value> {
        if let Backend::InvalidLocal(error) = &self.backend {
            return Err(invalid(error.to_string()));
        }
        if let Backend::Binary(_) = &self.backend {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "dynamic calls are not available on this transport",
            ));
        }
        let method = check_input(&self.contract, name, &args)?;
        match &mut self.backend {
            Backend::InvalidLocal(error) => Err(invalid(error.to_string())),
            Backend::Binary(_) => Err(ErrorKind::Unsupported.into()),
            Backend::Closed => Err(ErrorKind::BrokenPipe.into()),
            Backend::Local(service) => check_output(method, service.dispatch(name, args)?),
            Backend::Remote(remote) => {
                let frame = transport::encode(&Request::Call {
                    method: name.to_owned(),
                    args,
                })?;
                let reply = remote
                    .exchange(frame)
                    .and_then(Packet::json)
                    .and_then(|reply| match reply {
                        Reply::Ok { value } => check_output(method, value).map(Ok),
                        Reply::Error { message } => Ok(Err(io::Error::other(message))),
                        Reply::Hello { .. } => Err(invalid("unexpected hello during call")),
                    });
                match reply {
                    Ok(value) => value,
                    Err(e) => {
                        remote.stop(false);
                        Err(e)
                    }
                }
            }
        }
    }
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
    transport::write(&mut writer, &transport::encode(&hello)?)?;
    while let Some(frame) = transport::read(&mut reader)? {
        if let Packet::Binary(body) = frame {
            let reply = binary::dispatch_normalized(&mut service, &contract, &body)?;
            transport::write(&mut writer, &Packet::Binary(reply))?;
            continue;
        }
        let Request::Call { method, args } = frame.json()?;
        let result = check_input(&contract, &method, &args)
            .and_then(|signature| check_output(signature, service.dispatch(&method, args)?));
        let reply = match result {
            Ok(value) => Reply::Ok { value },
            Err(error) => Reply::Error {
                message: error.to_string(),
            },
        };
        let bytes = transport::encode(&reply).or_else(|_| {
            transport::encode(&Reply::Error {
                message: "reply exceeds frame limit".into(),
            })
        })?;
        transport::write(&mut writer, &bytes)?;
    }
    Ok(())
}

impl Remote {
    fn exchange(&self, frame: Packet) -> Result<Packet> {
        self.exchange_reusing(frame, Vec::new())
            .map(|(reply, _)| reply)
    }
}
