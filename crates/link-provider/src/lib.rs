#![deny(unsafe_op_in_unsafe_fn)]

use link_abi::{dispatch, Reply, MAX_OFFSET};
use link_macros::{catalog, export_ops, export_target};

mod operations;
use operations::*;

catalog!(export_ops);

export_target!();

/// Reads using a borrowed OS file descriptor or handle.
///
/// # Safety
///
/// In addition to the v1 buffer contract, `handle` must identify a live,
/// suitably opened host `File` for the entire call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn link_v1_read_at(
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_len: usize,
    offset: u64,
    handle: u64,
) -> Reply {
    if input_len != 0 || offset > MAX_OFFSET {
        return Reply::invalid();
    }
    // SAFETY: The caller guarantees the v1 buffers and keeps its File open.
    unsafe {
        dispatch(
            input,
            input_len,
            output,
            output_len,
            offset,
            |_, out, offset| read_borrowed(handle, out, offset),
        )
    }
}

#[cfg(target_os = "linux")]
unsafe fn read_borrowed(handle: u64, out: &mut [u8], offset: u64) -> Reply {
    use std::os::fd::BorrowedFd;

    let Ok(fd) = i32::try_from(handle) else {
        return Reply::invalid();
    };
    // SAFETY: The caller keeps this valid descriptor open throughout the
    // read. This borrow does not own or close it.
    let fd = unsafe { BorrowedFd::borrow_raw(fd) };
    match rustix::io::pread(fd, out, offset) {
        Ok(n) => Reply::ok(n),
        Err(err) => Reply::io(err.into()),
    }
}

#[cfg(target_os = "windows")]
unsafe fn read_borrowed(handle: u64, out: &mut [u8], offset: u64) -> Reply {
    use std::fs::File;
    use std::os::windows::io::{BorrowedHandle, RawHandle};

    let Ok(raw) = usize::try_from(handle) else {
        return Reply::invalid();
    };
    if raw == 0 || raw == usize::MAX {
        return Reply::invalid();
    }
    // SAFETY: The caller keeps this handle open. We acquire ownership of
    // only the duplicate below, never of the original.
    let handle = unsafe { BorrowedHandle::borrow_raw(raw as RawHandle) };
    match handle.try_clone_to_owned() {
        Ok(duplicate) => match linux_link::fs::read_at(&File::from(duplicate), out, offset) {
            Ok(n) => Reply::ok(n),
            Err(err) => Reply::io(err),
        },
        Err(err) => Reply::io(err),
    }
}
