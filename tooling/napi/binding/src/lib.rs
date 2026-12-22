#![deny(unsafe_code)]

use std::cell::RefCell;
use std::fs::File;
use std::io;
use std::path::Path;

use napi::bindgen_prelude::{BigInt, BufferSlice, Function, FunctionRef, Object, Unknown};
use napi::{Env, Error, JsValue, Result, Status};
use napi_derive::napi;

#[napi]
pub fn basename(path: String) -> Option<String> {
    prebind_util::path::basename(Path::new(&path)).map(|name| name.to_str().unwrap().to_owned())
}

#[napi]
pub fn basenames(paths: Vec<String>) -> Vec<Option<String>> {
    prebind_util::path::basenames(&paths)
}

#[napi]
pub fn basenames_json(input: String) -> Result<String> {
    prebind_util::basenames_json(&input)
        .map_err(|error| Error::new(Status::InvalidArg, error.to_string()))
}

#[napi]
pub struct Reader {
    file: RefCell<Option<File>>,
    guard: FunctionRef<(), Object<'static>>,
}

#[napi]
impl Reader {
    #[napi(constructor)]
    pub fn new(env: Env, path: String) -> Result<Self> {
        let file = File::open(path).map_err(io_error)?;
        let guard: Function<'_, (), Object<'static>> =
            env.run_script(include_str!("buffer_guard.js"))?;
        Ok(Self {
            file: RefCell::new(Some(file)),
            guard: guard.create_ref()?,
        })
    }

    #[napi(js_name = "readInto")]
    pub fn read_checked(&self, env: Env, buffer: Unknown<'_>, offset: BigInt) -> Result<u32> {
        if self.file.borrow().is_none() {
            return Err(Error::new(Status::GenericFailure, "Reader is closed"));
        }
        if !buffer.is_buffer()? {
            return Err(Error::new(Status::InvalidArg, "Expected a Buffer"));
        }
        let (negative, offset, lossless) = offset.get_u64();
        if negative || !lossless || offset > i64::MAX as u64 {
            return Err(Error::new(
                Status::InvalidArg,
                "Offset must be a bigint between 0 and 2^63 - 1",
            ));
        }

        // BufferSlice creates a mutable slice on conversion. Check the actual
        // backing store first, even if the caller loads the addon directly.
        let checked = self.guard.borrow_back(&env)?.apply(buffer, ())?;
        let buffer = checked
            .get::<BufferSlice<'_>>("buffer")?
            .ok_or_else(|| Error::new(Status::InvalidArg, "Expected a Buffer"))?;
        self.read_into(buffer, offset)
    }

    #[napi]
    pub fn close(&self) {
        self.file.borrow_mut().take();
    }
}

impl Reader {
    fn read_into(&self, mut buffer: BufferSlice<'_>, offset: u64) -> Result<u32> {
        if u32::try_from(buffer.len()).is_err() {
            return Err(Error::new(Status::InvalidArg, "Buffer length exceeds u32"));
        }
        let file = self.file.borrow();
        let file = file
            .as_ref()
            .ok_or_else(|| Error::new(Status::GenericFailure, "Reader is closed"))?;
        let count = prebind_util::fs::read_at(file, &mut buffer, offset).map_err(io_error)?;
        u32::try_from(count)
            .map_err(|_| Error::new(Status::GenericFailure, "Read count exceeds u32"))
    }
}

fn io_error(error: io::Error) -> Error {
    Error::new(Status::GenericFailure, error.to_string())
}
