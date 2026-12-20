#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
compile_error!("link-consumer supports Linux and Windows");

use std::ffi::{CString, OsString};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use libloading::Library;
use link_abi::{ordinary_name, Call, Reply, INVALID, IO, MAX_OFFSET, NOT_FOUND, OK, PANIC, SMALL};
use link_macros::catalog;
use sha2::{Digest, Sha256};

mod typed;

const TARGET: &str = env!("LINK_CARGO_TARGET");

/// A verified v1 native artifact whose handle stays loaded for the process.
pub struct LibraryV1 {
    library: &'static Library,
}

impl LibraryV1 {
    /// Verifies an independently trusted pin and negotiates the exact target.
    /// The artifact stays loaded even if negotiation fails; there is no unload
    /// or hot reload.
    ///
    /// # Safety
    ///
    /// Trust this native artifact and all its dependencies and initializers
    /// as host code. Keep the canonical artifact, directories, and dependencies
    /// private and immutable from verification through loading. The target
    /// query must implement the v1 ABI, including the byte borrow and reply
    /// contracts. A matching digest does not establish any of these facts.
    pub unsafe fn load(path: &Path, pin: &str) -> io::Result<Self> {
        let path = verified_path(path, pin)?;
        // SAFETY: The caller trusts the verified code and initializers.
        let library = Box::leak(Box::new(unsafe { Library::new(path) }.map_err(load_error)?));
        // SAFETY: The caller guarantees the ABI of the target query.
        let target = unsafe { lookup(library, b"link_v1_target\0")? };
        let mut reported = [0; TARGET.len()];
        let count = invoke(target, b"", &mut reported, 0, 0).map_err(|err| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("v1 target check failed: {err}"),
            )
        })?;
        if &reported[..count] != TARGET.as_bytes() {
            return Err(invalid_reply("v1 artifact target mismatch"));
        }
        Ok(Self { library })
    }

    /// Binds one ordinary operation. `target` and `read_at` are reserved.
    ///
    /// # Safety
    ///
    /// If present, this export must implement the ordinary v1 C ABI, use
    /// exclusively synchronous byte borrows, obey the reply contract, and
    /// be safe to call from multiple threads. The lookup cannot verify this.
    pub unsafe fn bind(&self, name: &str) -> io::Result<Operation> {
        if !ordinary_name(name) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid or reserved v1 operation name",
            ));
        }
        let symbol = CString::new(format!("link_v1_{name}")).expect("validated ASCII name");
        // SAFETY: The caller guarantees the ABI of the named ordinary export.
        let call = unsafe { lookup(self.library, symbol.as_bytes_with_nul())? };
        Ok(Operation { call })
    }
}

/// A cached ordinary v1 operation with no access to raw file handles.
pub struct Operation {
    call: Call,
}

impl Operation {
    /// Calls this operation with caller-owned buffers and a scalar argument.
    #[inline]
    pub fn call(&self, input: &[u8], output: &mut [u8], arg: u64) -> io::Result<usize> {
        invoke(self.call, input, output, arg, 0)
    }
}

/// Defines a typed subset or extension of the v1 catalog.
#[macro_export]
macro_rules! import_ops {
    ($vis:vis struct $name:ident { $($op:ident),+ $(,)? }) => {
        $vis struct $name {
            $($op: $crate::Operation,)+
        }

        impl $name {
            /// Verifies the artifact and caches the named operations.
            ///
            /// # Safety
            ///
            /// Uphold `LibraryV1::load` for the artifact and `LibraryV1::bind`
            /// for every requested symbol, including thread safety.
            pub unsafe fn load(
                path: &::std::path::Path,
                pin: &str,
            ) -> ::std::io::Result<Self> {
                // SAFETY: The caller warrants the load and each named symbol.
                let library = unsafe { $crate::LibraryV1::load(path, pin)? };
                Ok(Self {
                    $($op: unsafe { library.bind(stringify!($op))? },)+
                })
            }

            $(
                #[inline]
                pub fn $op(
                    &self, input: &[u8], output: &mut [u8], arg: u64,
                ) -> ::std::io::Result<usize> {
                    self.$op.call(input, output, arg)
                }
            )+
        }
    };
}

macro_rules! define_bindings {
    ($($op:ident),+ $(,)?) => {
        pub struct Bindings {
            $($op: Operation,)+
            read_at: Call,
        }

        impl Bindings {
            /// Verifies an independently trusted pin and binds the v1 API.
            /// Library handles remain loaded for the process lifetime even if
            /// negotiation fails. There is no unload or hot reload.
            ///
            /// # Safety
            ///
            /// Trust this native artifact and its native dependencies as host
            /// code, including their initializers. Keep the canonical file and
            /// directories private and immutable from verification through load.
            /// Every exported v1 symbol must implement the C ABI, byte and file
            /// borrow rules, and return protocol, and be safe to call from
            /// multiple threads. Verification cannot establish these facts.
            pub unsafe fn load(path: &Path, trusted_sha256: &str) -> io::Result<Self> {
                // SAFETY: The caller warrants the artifact and target query.
                let library = unsafe { LibraryV1::load(path, trusted_sha256)? };
                Ok(Self {
                    $(
                        // SAFETY: The caller guarantees the ABI of the v1 export.
                        $op: unsafe { library.bind(stringify!($op))? },
                    )+
                    // SAFETY: The caller guarantees the special v1 read ABI.
                    read_at: unsafe { lookup(library.library, b"link_v1_read_at\0")? },
                })
            }

            $(
                #[inline]
                pub fn $op(&self, input: &[u8], output: &mut [u8], arg: u64) -> io::Result<usize> {
                    self.$op.call(input, output, arg)
                }
            )+
        }
    };
}

catalog!(define_bindings);

impl Bindings {
    /// Reads at an absolute offset using a borrowed file. The Windows file
    /// cursor may change; the Linux cursor is preserved.
    pub fn read_at(&self, file: &File, output: &mut [u8], offset: u64) -> io::Result<usize> {
        if offset > MAX_OFFSET {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "offset exceeds i64::MAX",
            ));
        }
        invoke(self.read_at, b"", output, offset, raw_file(file))
    }

    pub fn basename(&self, path: &Path) -> io::Result<Option<OsString>> {
        #[cfg(target_os = "linux")]
        let input = path.as_os_str().as_encoded_bytes();
        #[cfg(target_os = "windows")]
        let input = path
            .to_str()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "path is not valid UTF-8"))?
            .as_bytes();

        let mut output = typed::sized_output(input.len())?;
        match self.path_basename(input, &mut output, 0) {
            Ok(0) => Err(invalid_reply("empty basename")),
            Ok(count) => {
                output.truncate(count);
                #[cfg(target_os = "linux")]
                {
                    use std::os::unix::ffi::OsStringExt;
                    Ok(Some(OsString::from_vec(output)))
                }
                #[cfg(target_os = "windows")]
                {
                    let text = String::from_utf8(output)
                        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
                    Ok(Some(text.into()))
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub fn sha256_digest(&self, input: &[u8]) -> io::Result<[u8; 32]> {
        let mut digest = [0; 32];
        if self.sha256(input, &mut digest, 0)? != digest.len() {
            return Err(invalid_reply("incorrect SHA-256 digest length"));
        }
        Ok(digest)
    }
}

#[cfg(target_os = "linux")]
fn raw_file(file: &File) -> u64 {
    use std::os::fd::AsRawFd;
    file.as_raw_fd() as u64
}

#[cfg(target_os = "windows")]
fn raw_file(file: &File) -> u64 {
    use std::os::windows::io::AsRawHandle;
    file.as_raw_handle().addr() as u64
}

fn verified_path(path: &Path, pin: &str) -> io::Result<PathBuf> {
    if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected 64 hex SHA-256 digits",
        ));
    }
    let path = path.canonicalize()?;
    if !fs::metadata(&path)?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "artifact is not a regular file",
        ));
    }
    let mut file = File::open(&path)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(pin) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "artifact SHA-256 pin mismatch",
        ));
    }
    Ok(path)
}

fn load_error(err: libloading::Error) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, err)
}

unsafe fn lookup(library: &Library, symbol: &[u8]) -> io::Result<Call> {
    // SAFETY: The caller warrants that this specific export has type Call.
    unsafe { library.get::<Call>(symbol) }
        .map(|symbol| *symbol)
        .map_err(load_error)
}

#[inline]
fn invoke(call: Call, input: &[u8], output: &mut [u8], arg: u64, handle: u64) -> io::Result<usize> {
    // SAFETY: The typed calls come from a trusted Bindings load. The slices
    // are initialized, disjoint and non-null, and live through this call.
    // A nonzero handle is only passed by read_at with a live borrowed File.
    let reply = unsafe {
        call(
            input.as_ptr(),
            input.len(),
            output.as_mut_ptr(),
            output.len(),
            arg,
            handle,
        )
    };
    decode_reply(reply, output.len())
}

fn invalid_reply(reason: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}

#[derive(Debug)]
struct SmallOutput(usize);

impl fmt::Display for SmallOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v1 output requires {} bytes", self.0)
    }
}

impl std::error::Error for SmallOutput {}

/// Reports the exact required capacity for a v1 `SMALL` error, if available.
pub fn required_capacity(err: &io::Error) -> Option<usize> {
    err.get_ref()?
        .downcast_ref::<SmallOutput>()
        .map(|small| small.0)
}

fn decode_reply(reply: Reply, capacity: usize) -> io::Result<usize> {
    match reply.status {
        OK => usize::try_from(reply.value)
            .ok()
            .filter(|&count| count <= capacity)
            .ok_or_else(|| invalid_reply("v1 returned an out-of-bounds count")),
        SMALL => {
            let required = usize::try_from(reply.value)
                .ok()
                .filter(|&n| n > capacity)
                .ok_or_else(|| invalid_reply("invalid v1 required capacity"))?;
            Err(io::Error::new(ErrorKind::WriteZero, SmallOutput(required)))
        }
        INVALID if reply.value == 0 => {
            Err(io::Error::new(ErrorKind::InvalidInput, "v1 rejected input"))
        }
        IO if reply.value == 0 => Err(io::Error::other("v1 operation reported an I/O error")),
        IO => Err(io::Error::from_raw_os_error(
            i32::try_from(reply.value).map_err(|_| invalid_reply("invalid v1 OS error code"))?,
        )),
        PANIC if reply.value == 0 => Err(io::Error::other("v1 operation panicked")),
        NOT_FOUND if reply.value == 0 => {
            Err(io::Error::new(ErrorKind::NotFound, "v1 value not found"))
        }
        _ => Err(invalid_reply("invalid v1 reply status or value")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_replies_are_rejected_without_trusting_their_values() {
        for reply in [
            Reply {
                status: OK,
                value: 5,
            },
            Reply {
                status: SMALL,
                value: 4,
            },
            Reply {
                status: IO,
                value: u64::MAX,
            },
            Reply {
                status: INVALID,
                value: 1,
            },
            Reply {
                status: PANIC,
                value: 1,
            },
            Reply {
                status: NOT_FOUND,
                value: 1,
            },
            Reply {
                status: i32::MAX,
                value: 0,
            },
        ] {
            assert_eq!(
                decode_reply(reply, 4).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn valid_replies_preserve_counts_and_os_errors() {
        assert_eq!(decode_reply(Reply::ok(4), 4).unwrap(), 4);
        let error = decode_reply(Reply::small(12), 4).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::WriteZero);
        assert!(error.to_string().contains("12 bytes"));
        assert_eq!(required_capacity(&error), Some(12));
        assert_eq!(
            required_capacity(&io::Error::from(ErrorKind::WriteZero)),
            None
        );
        let error = decode_reply(
            Reply {
                status: IO,
                value: 2,
            },
            4,
        )
        .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(2));
    }
}
