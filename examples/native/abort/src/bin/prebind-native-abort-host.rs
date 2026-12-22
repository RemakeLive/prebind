#![deny(unsafe_op_in_unsafe_fn)]

use std::io::{self, ErrorKind};
use std::path::Path;

use prebind_typed_example::ProbeClient;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin] = args.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: prebind-native-abort-host TRUSTED_FIXTURE PATH_SHA256",
        ));
    };
    // SAFETY: This disposable test host is only invoked with the explicitly
    // authorized local abort fixture built from this checkout.
    let runtime = unsafe {
        prebind_native::load(
            Path::new(path),
            pin.to_str().ok_or(ErrorKind::InvalidInput)?,
        )?
    };
    ProbeClient::resolve(runtime)?.noop()
}
