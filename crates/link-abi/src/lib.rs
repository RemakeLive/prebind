#![deny(unsafe_op_in_unsafe_fn)]

use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::slice;

pub const OK: i32 = 0;
pub const INVALID: i32 = 1;
pub const SMALL: i32 = 2;
pub const IO: i32 = 3;
pub const PANIC: i32 = 4;
pub const NOT_FOUND: i32 = 5;
pub const MAX_OFFSET: u64 = i64::MAX as u64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reply {
    pub status: i32,
    pub value: u64,
}

impl Reply {
    pub const fn ok(count: usize) -> Self {
        Self {
            status: OK,
            value: count as u64,
        }
    }

    pub const fn invalid() -> Self {
        Self {
            status: INVALID,
            value: 0,
        }
    }

    pub const fn small(required: usize) -> Self {
        Self {
            status: SMALL,
            value: required as u64,
        }
    }

    pub const fn not_found() -> Self {
        Self {
            status: NOT_FOUND,
            value: 0,
        }
    }

    pub fn io(error: io::Error) -> Self {
        Self {
            status: IO,
            value: error
                .raw_os_error()
                .and_then(|code| u64::try_from(code).ok())
                .unwrap_or(0),
        }
    }
}

pub type Call = unsafe extern "C" fn(*const u8, usize, *mut u8, usize, u64, u64) -> Reply;
pub type Operation = fn(&[u8], &mut [u8], u64) -> Reply;

pub const fn ordinary_name(name: &str) -> bool {
    if matches!(name.as_bytes(), b"target" | b"read_at" | b"" | b"_") {
        return false;
    }
    let bytes = name.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if !(byte.is_ascii_alphabetic() || byte == b'_' || i > 0 && byte.is_ascii_digit()) {
            return false;
        }
        i += 1;
    }
    true
}

pub fn write(out: &mut [u8], bytes: &[u8]) -> Reply {
    let Some(dst) = out.get_mut(..bytes.len()) else {
        return Reply::small(bytes.len());
    };
    dst.copy_from_slice(bytes);
    Reply::ok(bytes.len())
}

/// Checks the length and null preconditions and invokes the Rust operation.
///
/// # Safety
///
/// If both pointers are non-null and sizes are within `isize::MAX`, they must
/// point to initialized, disjoint byte ranges, each within one allocation.
/// Input must remain readable and not be mutated, and output must be
/// exclusively writable for the entire synchronous call. Neither pointer
/// is retained.
pub unsafe fn dispatch(
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_len: usize,
    arg: u64,
    op: impl FnOnce(&[u8], &mut [u8], u64) -> Reply,
) -> Reply {
    if input.is_null()
        || output.is_null()
        || input_len > isize::MAX as usize
        || output_len > isize::MAX as usize
    {
        return Reply::invalid();
    }
    match catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Null and length were checked; the caller guarantees two
        // initialized, disjoint ranges and synchronous borrowing.
        let input = unsafe { slice::from_raw_parts(input, input_len) };
        // SAFETY: The same contract makes this output exclusively writable.
        let output = unsafe { slice::from_raw_parts_mut(output, output_len) };
        op(input, output, arg)
    })) {
        Ok(reply) => reply,
        Err(payload) => {
            // A user-supplied panic payload can panic again on drop.
            std::mem::forget(payload);
            Reply {
                status: PANIC,
                value: 0,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn write_counts_bytes_and_reports_exact_capacity() {
        let mut out = [0xff; 4];
        assert_eq!(write(&mut out, b"abcde"), Reply::small(5));
        assert_eq!(out, [0xff; 4]);
        assert_eq!(write(&mut out, b"ab"), Reply::ok(2));
        assert_eq!(out, [b'a', b'b', 0xff, 0xff]);
    }

    #[test]
    fn dispatch_rejects_null_and_oversized_ranges_before_borrowing() {
        let input = [];
        let mut out = [];
        // SAFETY: Both calls violate prechecked conditions and form no slices.
        unsafe {
            assert_eq!(
                dispatch(
                    ptr::null(),
                    0,
                    out.as_mut_ptr(),
                    0,
                    0,
                    |_, _, _| unreachable!()
                ),
                Reply::invalid()
            );
            assert_eq!(
                dispatch(
                    input.as_ptr(),
                    0,
                    out.as_mut_ptr(),
                    usize::MAX,
                    0,
                    |_, _, _| unreachable!()
                ),
                Reply::invalid()
            );
        }
    }

    #[cfg(panic = "unwind")]
    #[test]
    fn dispatch_converts_an_unwinding_panic_to_status() {
        let input = [];
        let mut out = [];
        // SAFETY: The non-null empty slices are borrowed only for this call.
        let reply = unsafe {
            dispatch(input.as_ptr(), 0, out.as_mut_ptr(), 0, 0, |_, _, _| {
                panic!("synthetic panic")
            })
        };
        assert_eq!(
            reply,
            Reply {
                status: PANIC,
                value: 0
            }
        );
    }
}
