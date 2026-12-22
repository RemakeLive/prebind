#![forbid(unsafe_code)]
//! An optional, import-free Component Model implementation of the typed Probe.

use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

use prebind::{Bytes, Result, Runtime, MAX_FRAME};
use prebind_typed_example::{Probe, ProbeService};
use sha2::{Digest, Sha256};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};

mod bindings {
    wasmtime::component::bindgen!({ path: "../wit", world: "probe" });
}

const MAX_COMPONENT: usize = 8 * 1024 * 1024;
const MAX_MEMORY: usize = 16 * 1024 * 1024;
const FUEL: u64 = 10_000_000;

/// Compile and instantiate a pinned component with no imports or host capabilities.
/// An execution trap disables that instance; reopen to create a new one.
pub fn open(path: &Path, pin: &str) -> Result<Runtime> {
    let bytes = read_pinned(path, pin)?;
    let mut config = Config::new();
    config.consume_fuel(true);
    let engine = Engine::new(&config).map_err(wasm_error)?;
    let component = Component::new(&engine, bytes).map_err(wasm_error)?;
    if component.component_type().imports(&engine).len() != 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "component imports are disabled",
        ));
    }

    let limits = StoreLimitsBuilder::new()
        .memory_size(MAX_MEMORY)
        .instances(4)
        .memories(1)
        .tables(4)
        .table_elements(1024)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(&engine, limits);
    store.limiter(|limits| limits);
    store.set_fuel(FUEL).map_err(wasm_error)?;
    let guest = bindings::Probe::instantiate(&mut store, &component, &Linker::new(&engine))
        .map_err(wasm_error)?;
    Ok(Runtime::local(ProbeService(Adapter {
        store,
        guest,
        trapped: false,
    })))
}

fn read_pinned(path: &Path, pin: &str) -> Result<Vec<u8>> {
    if pin.len() != 64 || !pin.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected a SHA-256 hex pin",
        ));
    }
    let path = path.canonicalize()?;
    if !path.metadata()?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected a regular component file",
        ));
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_COMPONENT as u64 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected a component of at most 8 MiB",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_COMPONENT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_COMPONENT {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "component exceeds 8 MiB",
        ));
    }
    if !format!("{:x}", Sha256::digest(&bytes)).eq_ignore_ascii_case(pin) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "component pin mismatch",
        ));
    }
    Ok(bytes)
}

struct Adapter {
    store: Store<StoreLimits>,
    guest: bindings::Probe,
    trapped: bool,
}

impl Adapter {
    fn execute<T>(
        &mut self,
        call: impl FnOnce(&bindings::Probe, &mut Store<StoreLimits>) -> wasmtime::Result<T>,
    ) -> Result<T> {
        if self.trapped {
            return Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "component instance disabled after a trap",
            ));
        }
        self.store.set_fuel(FUEL).map_err(wasm_error)?;
        // Wasmtime 50 typed calls run canonical ABI post-return internally.
        call(&self.guest, &mut self.store).map_err(|error| {
            self.trapped = true;
            wasm_error(error)
        })
    }
}

impl Probe for Adapter {
    fn noop(&mut self) -> Result<()> {
        self.execute(|guest, store| guest.call_noop(store))
    }

    fn increment(&mut self, n: u64) -> Result<u64> {
        self.execute(|guest, store| guest.call_increment(store, n))?
            .map_err(io::Error::other)
    }

    fn echo(&mut self, bytes: Bytes) -> Result<Bytes> {
        if bytes.len() > MAX_FRAME {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "component echo exceeds 1 MiB",
            ));
        }
        let reply = self.execute(|guest, store| guest.call_echo(store, &bytes))?;
        if reply.len() > MAX_FRAME {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "component echo reply exceeds 1 MiB",
            ));
        }
        Ok(Bytes(reply))
    }
}

fn wasm_error(error: wasmtime::Error) -> io::Error {
    io::Error::other(format!("{error:#}"))
}
