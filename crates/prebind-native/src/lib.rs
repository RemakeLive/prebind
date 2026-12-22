#![deny(unsafe_op_in_unsafe_fn)]
//! Explicitly trusted, in-process native transport for Prebind's typed protocol.

use std::io::{self, ErrorKind, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::{fs, mem, slice};

use libloading::Library;
use prebind::{BinaryDispatcher, BinaryTransport, Result, Runtime, Service, MAX_FRAME};

const _: () = assert!(prebind::PROTOCOL_VERSION == 2);

type Entry = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> usize;

/// Load one explicitly pinned library and negotiate its typed contract.
/// The library remains loaded even if symbol lookup or negotiation fails.
///
/// # Safety
///
/// The caller must independently trust the library, its native dependencies,
/// and their initialization and termination code. The explicit path and all
/// loader dependencies must remain private and immutable through verification
/// and loading. A matching digest is not a substitute for this trust.
///
/// The caller must ensure that `prebind_binary_v2` is a function conforming to
/// [`export!`]'s platform C ABI and buffer contract, and that calling it is
/// sound on the loading thread, including concurrently with other runtimes.
/// It must not retain buffer pointers, unwind across the ABI, or impose
/// additional preconditions on callers. Loading runs arbitrary native code
/// with the host's rights; it has no isolation or enforced deadline.
pub unsafe fn load(path: &Path, pin: &str) -> Result<Runtime> {
    if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected a SHA-256 hex pin",
        ));
    }
    let path = path.canonicalize()?;
    if !fs::metadata(&path)?.is_file() || !prebind::digest(&path)?.eq_ignore_ascii_case(pin) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "native library pin mismatch or non-file",
        ));
    }

    // SAFETY: The caller authorizes the pinned library, its initialization,
    // termination, and dependencies under the loader's search policy.
    let library = unsafe { Library::new(path) }.map_err(io::Error::other)?;
    let library = Box::leak(Box::new(library));
    // SAFETY: The caller guarantees the symbol is a function with exactly Entry's ABI.
    let entry =
        *unsafe { library.get::<Entry>(b"prebind_binary_v2\0") }.map_err(io::Error::other)?;
    let mut transport = NativeTransport {
        entry,
        out: vec![0; MAX_FRAME],
    };
    let contract = prebind::serde_json::from_slice(transport.invoke(&[])?)?;
    Runtime::from_transport(contract, transport)
}

struct NativeTransport {
    entry: Entry,
    out: Vec<u8>,
}

impl NativeTransport {
    fn invoke(&mut self, request: &[u8]) -> Result<&[u8]> {
        if request.len() > MAX_FRAME {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "native request exceeds limit",
            ));
        }
        // SAFETY: `load` established the function's contract and leaked the
        // library. The slices are disjoint and live for this synchronous call.
        let len = unsafe {
            (self.entry)(
                request.as_ptr(),
                request.len(),
                self.out.as_mut_ptr(),
                self.out.len(),
            )
        };
        if len == 0 || len > self.out.len() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid native reply length",
            ));
        }
        Ok(&self.out[..len])
    }
}

impl BinaryTransport for NativeTransport {
    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>> {
        if request.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "empty native request is reserved",
            ));
        }
        self.invoke(request).map(<[u8]>::to_vec)
    }
}

struct ContractBytes(Vec<u8>);

impl Write for ContractBytes {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        if bytes.len() > MAX_FRAME - self.0.len() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "native contract exceeds limit",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Export `prebind_binary_v2` for a stateless typed service.
///
/// The expression constructs a fresh service for each invocation, including
/// contract inspection. All items in a single batch share that one instance.
/// Export at most once per library.
#[macro_export]
macro_rules! export {
    ($service:expr $(,)?) => {
        /// Prebind protocol 2 native entry point.
        ///
        /// # Safety
        /// `input` must reference `len` readable bytes for the call (or have
        /// zero length). `out` must reference `cap` writable, exclusively
        /// accessible bytes disjoint from `input` for the call.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn prebind_binary_v2(
            input: *const u8,
            len: usize,
            out: *mut u8,
            cap: usize,
        ) -> usize {
            let make = || $service;
            // SAFETY: The exported function and the bridge have the same buffer contract.
            unsafe { $crate::export_call(input, len, out, cap, make) }
        }
    };
}

#[doc(hidden)]
/// Dispatch a native request and copy its complete reply to caller storage.
///
/// # Safety
///
/// `input` must reference `len` immutable readable bytes in one allocation
/// for the call, except that it is ignored when `len` is zero. `out` must
/// reference `cap` writable, exclusively accessible bytes in one allocation,
/// disjoint from the input. Neither buffer may change concurrently.
pub unsafe fn export_call<S: Service>(
    input: *const u8,
    len: usize,
    out: *mut u8,
    cap: usize,
    make: impl FnOnce() -> S,
) -> usize {
    let result = panic::catch_unwind(AssertUnwindSafe(move || -> Option<Vec<u8>> {
        if len > MAX_FRAME
            || cap == 0
            || cap > MAX_FRAME
            || out.is_null()
            || (len != 0 && input.is_null())
        {
            return None;
        }
        let mut dispatcher = BinaryDispatcher::new(make()).ok()?;
        if len == 0 {
            let mut contract = ContractBytes(Vec::new());
            prebind::serde_json::to_writer(&mut contract, dispatcher.contract()).ok()?;
            Some(contract.0)
        } else {
            // SAFETY: The caller supplies `len` readable bytes; nonzero
            // length, null, and the frame limit were checked above.
            dispatcher
                .dispatch(unsafe { slice::from_raw_parts(input, len) })
                .ok()
        }
    }));
    let reply = match result {
        Ok(Some(reply)) if reply.len() <= cap => reply,
        Err(payload) => {
            // A panic payload's destructor can also panic across the ABI.
            mem::forget(payload);
            return 0;
        }
        _ => return 0,
    };
    // SAFETY: The caller supplies exclusive writable bytes for `cap` and
    // `reply` is a separate allocation. The complete reply fits in `cap`.
    unsafe { out.copy_from_nonoverlapping(reply.as_ptr(), reply.len()) };
    reply.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[prebind::library(name = "bridge_test", version = 1)]
    pub trait Test {
        fn count(&mut self, n: u64) -> Result<u64>;
        fn alpha(&mut self) -> Result<()>;
    }

    struct TestImpl(u64);

    struct PanicPayload;

    impl Drop for PanicPayload {
        fn drop(&mut self) {
            panic!("the bridge must not drop an unwound payload");
        }
    }

    impl Test for TestImpl {
        fn count(&mut self, n: u64) -> Result<u64> {
            if n == 99 {
                panic::panic_any(PanicPayload);
            }
            self.0 += n;
            Ok(self.0)
        }

        fn alpha(&mut self) -> Result<()> {
            Ok(())
        }
    }

    export!(TestService(TestImpl(0)));

    fn call(input: &[u8], out: &mut [u8]) -> usize {
        // SAFETY: Both slices are valid, disjoint, and remain live for the call.
        unsafe { prebind_binary_v2(input.as_ptr(), input.len(), out.as_mut_ptr(), out.len()) }
    }

    #[test]
    fn rejects_missing_files_and_bad_pins_before_mapping() {
        let executable = std::env::current_exe().unwrap();
        let missing = executable.with_extension(format!("missing-{}", std::process::id()));
        // SAFETY: Both calls are to trusted local test paths, and neither may
        // map anything: the first is absent and the second pin does not match.
        let (absent, wrong_pin, invalid) = unsafe {
            let digest = prebind::digest(&executable).unwrap();
            let first = if digest.starts_with('0') { "1" } else { "0" };
            let different = format!("{first}{}", &digest[1..]);
            (
                load(&missing, &digest),
                load(&executable, &different),
                load(&executable, "bad"),
            )
        };
        assert!(matches!(absent, Err(e) if e.kind() == ErrorKind::NotFound));
        assert!(matches!(wrong_pin, Err(e) if e.kind() == ErrorKind::PermissionDenied));
        assert!(matches!(invalid, Err(e) if e.kind() == ErrorKind::InvalidInput));
    }

    #[test]
    fn exports_a_normalized_contract_and_fresh_state_for_each_call() {
        let mut out = [0; 512];
        let len = call(&[], &mut out);
        let contract: prebind::Contract = prebind::serde_json::from_slice(&out[..len]).unwrap();
        assert_eq!(contract.methods[0].name, "alpha");
        assert_eq!(contract.methods[1].name, "count");

        let count = [0, 1, 0, 0, 0, 0x91, 7];
        let len = call(&count, &mut out);
        assert_eq!(&out[..len], &[0, 7]);
        let len = call(&count, &mut out);
        assert_eq!(&out[..len], &[0, 7]);
        let batch = [1, 1, 0, 0, 0, 0x92, 0x91, 7, 0x91, 5];
        let len = call(&batch, &mut out);
        assert_eq!(&out[..len], &[0, 0x92, 7, 12]);
    }

    #[test]
    fn malformed_requests_and_small_buffers_leave_output_untouched() {
        let mut out = [0x55; 16];
        assert_eq!(call(&[0, 1, 0, 0, 0, 0x91], &mut out), 0);
        assert_eq!(call(&vec![0; MAX_FRAME + 1], &mut out), 0);
        assert_eq!(call(&[], &mut out), 0);
        assert_eq!(call(&[0, 1, 0, 0, 0, 0x91, 7], &mut out[..1]), 0);
        assert_eq!(out, [0x55; 16]);

        let mut over_limit = vec![0x55; MAX_FRAME + 1];
        assert_eq!(call(&[0, 0, 0, 0, 0, 0xc0], &mut over_limit), 0);
        assert!(over_limit.iter().all(|&b| b == 0x55));
    }

    #[test]
    fn does_not_retry_if_dispatch_fills_more_than_the_caller_can_accept() {
        let input = [0, 1, 0, 0, 0, 0x91, 7];
        let mut out = [0x55];
        let calls = std::cell::Cell::new(0);
        // SAFETY: The input and output refer to disjoint buffers of the given lengths.
        let len = unsafe {
            export_call(
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                out.len(),
                || {
                    calls.set(calls.get() + 1);
                    TestService(TestImpl(0))
                },
            )
        };
        assert_eq!(calls.get(), 1);
        assert_eq!(len, 0);
        assert_eq!(out, [0x55]);
    }

    #[test]
    fn contains_provider_unwinding_without_dropping_the_panic_payload() {
        let mut out = [0x55; 16];
        assert_eq!(call(&[0, 1, 0, 0, 0, 0x91, 99], &mut out), 0);
        assert_eq!(out, [0x55; 16]);
        let len = call(&[0, 0, 0, 0, 0, 0xc0], &mut out);
        assert_eq!(&out[..len], &[0, 0xc0]);
    }
}
