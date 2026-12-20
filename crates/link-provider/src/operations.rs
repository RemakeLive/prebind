#![forbid(unsafe_code)]

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::str;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{read::MultiGzDecoder, write::GzEncoder, Compression};
use link_abi::{write, Reply, MAX_OFFSET};
use percent_encoding::{percent_decode, percent_encode, AsciiSet, NON_ALPHANUMERIC};
use sha2::{Digest, Sha256};

const URL_ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[cfg(target_os = "linux")]
fn path_input(input: &[u8]) -> Option<&Path> {
    use std::os::unix::ffi::OsStrExt;
    Some(Path::new(OsStr::from_bytes(input)))
}

#[cfg(target_os = "windows")]
fn path_input(input: &[u8]) -> Option<&Path> {
    str::from_utf8(input).ok().map(Path::new)
}

fn component(input: &[u8], out: &mut [u8], select: fn(&Path) -> Option<&OsStr>) -> Reply {
    let Some(path) = path_input(input) else {
        return Reply::invalid();
    };
    match select(path) {
        Some(name) => write(out, name.as_encoded_bytes()),
        None => Reply::not_found(),
    }
}

pub(super) fn path_basename(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    component(input, out, Path::file_name)
}

pub(super) fn path_extension(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    component(input, out, Path::extension)
}

pub(super) fn path_parent(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    component(input, out, |path| path.parent().map(Path::as_os_str))
}

pub(super) fn path_stem(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    component(input, out, Path::file_stem)
}

pub(super) fn fs_read(input: &[u8], out: &mut [u8], offset: u64) -> Reply {
    let Ok(path) = str::from_utf8(input) else {
        return Reply::invalid();
    };
    if offset > MAX_OFFSET {
        return Reply::invalid();
    }
    match File::open(path).and_then(|file| linux_link::fs::read_at(&file, out, offset)) {
        Ok(n) => Reply::ok(n),
        Err(err) => Reply::io(err),
    }
}

pub(super) fn fs_size(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    let Ok(path) = str::from_utf8(input) else {
        return Reply::invalid();
    };
    match std::fs::metadata(path) {
        Ok(metadata) => write(out, metadata.len().to_string().as_bytes()),
        Err(err) => Reply::io(err),
    }
}

pub(super) fn text_upper(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    match str::from_utf8(input) {
        Ok(text) => write(out, text.to_uppercase().as_bytes()),
        Err(_) => Reply::invalid(),
    }
}

pub(super) fn text_lower(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    match str::from_utf8(input) {
        Ok(text) => write(out, text.to_lowercase().as_bytes()),
        Err(_) => Reply::invalid(),
    }
}

pub(super) fn text_trim(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    match str::from_utf8(input) {
        Ok(text) => write(out, text.trim().as_bytes()),
        Err(_) => Reply::invalid(),
    }
}

pub(super) fn bytes_reverse(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    let Some(dst) = out.get_mut(..input.len()) else {
        return Reply::small(input.len());
    };
    for (dst, &src) in dst.iter_mut().zip(input.iter().rev()) {
        *dst = src;
    }
    Reply::ok(input.len())
}

pub(super) fn bytes_len(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    write(out, input.len().to_string().as_bytes())
}

pub(super) fn hex_encode(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    let Some(required) = input.len().checked_mul(2) else {
        return Reply::invalid();
    };
    let Some(dst) = out.get_mut(..required) else {
        return Reply::small(required);
    };
    match hex::encode_to_slice(input, dst) {
        Ok(()) => Reply::ok(required),
        Err(_) => Reply::invalid(),
    }
}

pub(super) fn hex_decode(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    if !input.len().is_multiple_of(2) || !input.iter().all(u8::is_ascii_hexdigit) {
        return Reply::invalid();
    }
    let required = input.len() / 2;
    let Some(dst) = out.get_mut(..required) else {
        return Reply::small(required);
    };
    match hex::decode_to_slice(input, dst) {
        Ok(()) => Reply::ok(required),
        Err(_) => Reply::invalid(),
    }
}

pub(super) fn base64_encode(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    let Some(required) = base64::encoded_len(input.len(), true) else {
        return Reply::invalid();
    };
    if out.len() < required {
        return Reply::small(required);
    }
    match STANDARD.encode_slice(input, out) {
        Ok(n) => Reply::ok(n),
        Err(_) => Reply::invalid(),
    }
}

pub(super) fn base64_decode(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    match STANDARD.decode(input) {
        Ok(decoded) => write(out, &decoded),
        Err(_) => Reply::invalid(),
    }
}

pub(super) fn sha256(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    write(out, &Sha256::digest(input))
}

struct CountOutput<'a> {
    bytes: &'a mut [u8],
    count: usize,
}

impl Write for CountOutput<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(remaining) = self.bytes.get_mut(self.count..) {
            let len = remaining.len().min(bytes.len());
            remaining[..len].copy_from_slice(&bytes[..len]);
        }
        self.count = self
            .count
            .checked_add(bytes.len())
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn gzip(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    let writer = CountOutput {
        bytes: out,
        count: 0,
    };
    let mut encoder = GzEncoder::new(writer, Compression::default());
    match encoder.write_all(input).and_then(|()| encoder.finish()) {
        Ok(writer) if writer.count <= writer.bytes.len() => Reply::ok(writer.count),
        Ok(writer) => Reply::small(writer.count),
        Err(err) => Reply::io(err),
    }
}

pub(super) fn gunzip(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    let mut decoder = MultiGzDecoder::new(input);
    let mut written = 0;
    while written < out.len() {
        match decoder.read(&mut out[written..]) {
            Ok(0) => return Reply::ok(written),
            Ok(n) => written += n,
            Err(_) => return Reply::invalid(),
        }
    }
    match decoder.read(&mut [0]) {
        Ok(0) => Reply::ok(written),
        _ => Reply::invalid(),
    }
}

pub(super) fn json_basenames(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    match str::from_utf8(input)
        .ok()
        .and_then(|json| linux_link::basenames_json(json).ok())
    {
        Some(json) => write(out, json.as_bytes()),
        None => Reply::invalid(),
    }
}

pub(super) fn time_unix_ms(_: &[u8], out: &mut [u8], _: u64) -> Reply {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => write(out, elapsed.as_millis().to_string().as_bytes()),
        Err(_) => Reply::invalid(),
    }
}

pub(super) fn os_name(_: &[u8], out: &mut [u8], _: u64) -> Reply {
    write(out, std::env::consts::OS.as_bytes())
}

pub(super) fn arch_name(_: &[u8], out: &mut [u8], _: u64) -> Reply {
    write(out, std::env::consts::ARCH.as_bytes())
}

pub(super) fn url_encode(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    write(
        out,
        percent_encode(input, URL_ESCAPE).to_string().as_bytes(),
    )
}

pub(super) fn url_decode(input: &[u8], out: &mut [u8], _: u64) -> Reply {
    for (index, &byte) in input.iter().enumerate() {
        if byte == b'%'
            && !input
                .get(index + 1..index + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
        {
            return Reply::invalid();
        }
    }
    write(out, &percent_decode(input).collect::<Vec<_>>())
}
