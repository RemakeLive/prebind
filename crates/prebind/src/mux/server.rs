use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Read, Write};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread;

use crate::process;
use crate::{invalid, BinaryDispatcher, Contract, Result, Service, PROTOCOL_VERSION};

use super::wire::{
    self, Agreement, Hello, Request, Response, CAPABILITY, MAX_PAYLOAD, MAX_WINDOW, MAX_WORKERS,
};

/// Provider negotiation limits. No method runs in parallel by default.
#[derive(Clone, Copy)]
pub struct ServeOptions<'a> {
    pub parallel: &'a [&'a str],
    pub workers: u16,
    pub inflight: u16,
}

impl Default for ServeOptions<'_> {
    fn default() -> Self {
        Self {
            parallel: &[],
            workers: 0,
            inflight: 16,
        }
    }
}

type Cancellation = Arc<AtomicBool>;
type Active = Mutex<BTreeMap<u64, Cancellation>>;

thread_local! {
    static CURRENT: RefCell<Option<Cancellation>> = const { RefCell::new(None) };
}

/// Whether the current job has been asked to stop. This does not interrupt work,
/// undo effects, or propagate to threads spawned by a handler.
pub fn cancelled() -> bool {
    CURRENT.with(|current| {
        current
            .borrow()
            .as_ref()
            .is_some_and(|job| job.load(Ordering::Relaxed))
    })
}

/// Serve multiplexed calls on stdio using one exclusive instance and independent
/// instances for the explicit parallel allowlist. Reserve stdout for protocol frames.
pub fn serve<S: Service + Send>(
    factory: impl FnMut() -> S,
    options: ServeOptions<'_>,
) -> Result<()> {
    serve_io(io::stdin().lock(), io::stdout(), factory, options)
}

/// Serve multiplexed calls on an explicitly supplied byte stream.
pub fn serve_io<S: Service + Send>(
    mut input: impl Read,
    mut output: impl Write + Send,
    mut factory: impl FnMut() -> S,
    options: ServeOptions<'_>,
) -> Result<()> {
    if options.workers > MAX_WORKERS
        || !(1..=MAX_WINDOW).contains(&options.inflight)
        || options.parallel.is_empty() != (options.workers == 0)
    {
        return Err(invalid("invalid mux service limits"));
    }
    let exclusive = dispatcher(&mut factory)?;
    let mut hello = Hello {
        capability: CAPABILITY.into(),
        protocol: PROTOCOL_VERSION,
        contract: exclusive.contract().clone(),
        parallel: options.parallel.iter().map(|name| (*name).into()).collect(),
        workers: options.workers,
        inflight: options.inflight,
        payload: MAX_PAYLOAD,
    };
    let parallel = hello.validate()?;
    let workers = (0..options.workers)
        .map(|_| {
            let worker = dispatcher(&mut factory)?;
            if worker.contract() != exclusive.contract() {
                return Err(invalid("mux factory produced inconsistent contracts"));
            }
            Ok(worker)
        })
        .collect::<Result<Vec<_>>>()?;
    process::write(&mut output, &wire::json(&hello)?)?;
    let agreement: Agreement = process::read(&mut input, Vec::new())?
        .ok_or(ErrorKind::UnexpectedEof)?
        .json()?;
    agreement.validate(hello.inflight)?;
    process::write(&mut output, &wire::json(&agreement)?)?;

    let active = Active::default();
    let output = Mutex::new(output);
    thread::scope(|scope| {
        let jobs = usize::from(agreement.inflight);
        let (exclusive_tx, exclusive_rx) = mpsc::sync_channel(jobs);
        let (parallel_tx, parallel_rx) = mpsc::sync_channel(jobs);
        let only = Arc::new(Mutex::new(exclusive_rx));
        let many = Arc::new(Mutex::new(parallel_rx));
        for (service, queue) in std::iter::once((exclusive, only))
            .chain(workers.into_iter().map(|worker| (worker, many.clone())))
        {
            let (active, output) = (&active, &output);
            thread::Builder::new()
                .name("prebind-mux-dispatch".into())
                .spawn_scoped(scope, move || dispatch(service, &queue, active, output))?;
        }
        let result = receive(
            &mut input,
            &hello.contract,
            &parallel,
            jobs,
            &active,
            [&exclusive_tx, &parallel_tx],
        );
        for cancel in active.lock().expect("mux jobs lock").values() {
            cancel.store(true, Ordering::Relaxed);
        }
        drop(exclusive_tx);
        drop(parallel_tx);
        result
    })
}

fn dispatcher<S: Service>(factory: &mut impl FnMut() -> S) -> Result<BinaryDispatcher<S>> {
    let service = factory();
    if !service.supports_binary() {
        return Err(invalid("mux requires a typed binary service"));
    }
    BinaryDispatcher::new(service)
}

struct Job {
    id: u64,
    body: crate::Bytes,
    cancel: Cancellation,
}

fn receive(
    input: &mut impl Read,
    contract: &Contract,
    parallel: &[bool],
    window: usize,
    active: &Active,
    lanes: [&mpsc::SyncSender<Job>; 2],
) -> Result<()> {
    let mut last = 0;
    while let Some(packet) = process::read(input, Vec::new())? {
        match wire::decode(packet)? {
            Request::Call { id, body } => {
                if id <= last {
                    return Err(invalid("duplicate or out-of-order mux request ID"));
                }
                let (method, _) = wire::typed_request(contract, &body)?;
                let cancel = Arc::new(AtomicBool::new(false));
                {
                    let mut active = active.lock().expect("mux jobs lock");
                    if active.len() >= window {
                        return Err(invalid("mux client exceeded negotiated window"));
                    }
                    active.insert(id, cancel.clone());
                }
                last = id;
                lanes[usize::from(parallel[method])]
                    .try_send(Job { id, body, cancel })
                    .map_err(|_| invalid("mux service queue unavailable"))?;
            }
            Request::Cancel { id } => {
                if id == 0 || id > last {
                    return Err(invalid("unknown mux cancellation ID"));
                }
                if let Some(cancel) = active.lock().expect("mux jobs lock").get(&id) {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
        }
    }
    Ok(())
}

fn dispatch<S: Service>(
    mut service: BinaryDispatcher<S>,
    queue: &Mutex<mpsc::Receiver<Job>>,
    active: &Active,
    output: &Mutex<impl Write>,
) {
    loop {
        let job = queue.lock().expect("mux dispatch queue lock").recv();
        let Ok(Job { id, body, cancel }) = job else {
            break;
        };
        let response = if cancel.load(Ordering::Relaxed) {
            Response::Cancelled { id }
        } else {
            CURRENT.with(|current| current.replace(Some(cancel.clone())));
            let response = service.dispatch(&body);
            CURRENT.with(|current| current.replace(None));
            if cancel.load(Ordering::Relaxed) {
                Response::Cancelled { id }
            } else {
                match response {
                    Ok(body) if body.len() <= MAX_PAYLOAD => Response::Reply {
                        id,
                        body: body.into(),
                    },
                    Ok(_) => Response::Reply {
                        id,
                        body: b"\x01mux reply exceeds frame limit".to_vec().into(),
                    },
                    Err(_) => Response::Fault { id },
                }
            }
        };
        active.lock().expect("mux jobs lock").remove(&id);
        if wire::encode(&response)
            .and_then(|packet| {
                process::write(&mut *output.lock().expect("mux output lock"), &packet)
            })
            .is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Method, Type, Value};

    struct Fixture;

    impl Service for Fixture {
        fn contract(&self) -> Contract {
            Contract {
                name: "fixture".into(),
                version: 1,
                methods: vec![Method {
                    name: "tick".into(),
                    params: vec![],
                    output: Type::Unit,
                }],
            }
        }
        fn dispatch(&mut self, _: &str, _: Value) -> Result<Value> {
            Ok(Value::Null)
        }
        fn supports_binary(&self) -> bool {
            true
        }
        fn dispatch_typed(
            &mut self,
            _: &str,
            _: crate::binary::BinaryRequest<'_>,
        ) -> Result<Vec<u8>> {
            crate::binary::finish(Ok(()))
        }
    }

    fn encoded(requests: &[Request]) -> Result<Vec<u8>> {
        let mut input = Vec::new();
        process::write(&mut input, &wire::json(&Agreement::new(2))?)?;
        for request in requests {
            process::write(&mut input, &wire::encode(request)?)?;
        }
        Ok(input)
    }

    #[test]
    fn rejects_replayed_calls_and_unissued_cancellations() -> Result<()> {
        let call = || Request::Call {
            id: 1,
            body: vec![0, 0, 0, 0, 0, 0xc0].into(),
        };
        for (data, expected) in [
            (encoded(&[call(), call()])?, "duplicate or out-of-order"),
            (
                encoded(&[Request::Cancel { id: 1 }])?,
                "unknown mux cancellation ID",
            ),
        ] {
            let error = serve_io(
                data.as_slice(),
                Vec::new(),
                || Fixture,
                ServeOptions::default(),
            )
            .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        Ok(())
    }
}
