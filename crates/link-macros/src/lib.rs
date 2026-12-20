#![forbid(unsafe_code)]

/// Passes the v1 catalog (excluding the two special symbols) to a macro.
#[macro_export]
macro_rules! catalog {
    ($callback:ident) => {
        $callback! {
            path_basename, path_extension, path_parent, path_stem,
            fs_read, fs_size, text_upper, text_lower, text_trim,
            bytes_reverse, bytes_len, hex_encode, hex_decode, base64_encode,
            base64_decode, sha256, gzip, gunzip, json_basenames, time_unix_ms,
            os_name, arch_name, url_encode, url_decode,
        }
    };
}

/// Exports safe `link_abi::Operation` functions in the invoking module.
///
/// Use one invocation per module and provide `link-abi` as a dependency.
/// The ordinary operation names `target` and `read_at` are reserved.
#[macro_export]
macro_rules! export_ops {
    ($($name:ident),+ $(,)?) => {
        mod link_v1_exports {
            $(
                const _: () = assert!(::link_abi::ordinary_name(stringify!($name)), "invalid or reserved v1 operation name");

                #[unsafe(export_name = concat!("link_v1_", stringify!($name)))]
                unsafe extern "C" fn $name(
                    input: *const u8,
                    input_len: usize,
                    output: *mut u8,
                    output_len: usize,
                    arg: u64,
                    handle: u64,
                ) -> ::link_abi::Reply {
                    if handle != 0 {
                        return ::link_abi::Reply::invalid();
                    }
                    let op: ::link_abi::Operation = super::$name;
                    // SAFETY: The caller owes the buffer contract of v1.
                    unsafe { ::link_abi::dispatch(input, input_len, output, output_len, arg, op) }
                }
            )+
        }
    };
}

/// Exports the v1 target query. In `build.rs`, pass Cargo's target to rustc:
///
/// ```no_run
/// println!("cargo:rustc-env=LINK_CARGO_TARGET={}", std::env::var("TARGET").unwrap());
/// ```
#[macro_export]
macro_rules! export_target {
    () => {
        #[doc = "Reports the exact Cargo target.\n\n# Safety\n\nThe caller must uphold `link_abi::dispatch`'s buffer contract."]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn link_v1_target(
            input: *const u8,
            input_len: usize,
            output: *mut u8,
            output_len: usize,
            arg: u64,
            handle: u64,
        ) -> ::link_abi::Reply {
            if input_len != 0 || arg != 0 || handle != 0 {
                return ::link_abi::Reply::invalid();
            }
            // SAFETY: The caller guarantees the v1 buffer contract.
            unsafe {
                ::link_abi::dispatch(input, input_len, output, output_len, arg, |_, out, _| {
                    ::link_abi::write(out, env!("LINK_CARGO_TARGET").as_bytes())
                })
            }
        }
    };
}
