use std::io::{self, ErrorKind};
use std::path::Path;

use super::{invalid_reply, required_capacity, Bindings};

impl Bindings {
    pub fn uppercase(&self, input: &str) -> io::Result<String> {
        utf8(transform(input.len(), |out| {
            self.text_upper(input.as_bytes(), out, 0)
        })?)
    }

    pub fn lowercase(&self, input: &str) -> io::Result<String> {
        utf8(transform(input.len(), |out| {
            self.text_lower(input.as_bytes(), out, 0)
        })?)
    }

    pub fn trim(&self, input: &str) -> io::Result<String> {
        utf8(transform(input.len(), |out| {
            self.text_trim(input.as_bytes(), out, 0)
        })?)
    }

    pub fn encode_hex(&self, input: &[u8]) -> io::Result<String> {
        utf8(transform(input.len(), |out| {
            self.hex_encode(input, out, 0)
        })?)
    }

    pub fn decode_hex(&self, input: &str) -> io::Result<Vec<u8>> {
        transform(input.len() / 2, |out| {
            self.hex_decode(input.as_bytes(), out, 0)
        })
    }

    pub fn encode_base64(&self, input: &[u8]) -> io::Result<String> {
        utf8(transform(input.len(), |out| {
            self.base64_encode(input, out, 0)
        })?)
    }

    pub fn decode_base64(&self, input: &str) -> io::Result<Vec<u8>> {
        transform(input.len() / 4 * 3, |out| {
            self.base64_decode(input.as_bytes(), out, 0)
        })
    }

    pub fn percent_encode(&self, input: &[u8]) -> io::Result<String> {
        utf8(transform(input.len(), |out| {
            self.url_encode(input, out, 0)
        })?)
    }

    pub fn percent_decode(&self, input: &str) -> io::Result<Vec<u8>> {
        transform(input.len(), |out| self.url_decode(input.as_bytes(), out, 0))
    }

    pub fn compress(&self, input: &[u8]) -> io::Result<Vec<u8>> {
        transform(input.len().min(4096), |out| self.gzip(input, out, 0))
    }

    /// Decodes at most `limit` bytes. A larger stream is rejected and the
    /// output buffer is never expanded or retried.
    pub fn decompress(&self, input: &[u8], limit: usize) -> io::Result<Vec<u8>> {
        let mut output = sized_output(limit)?;
        let count = self.gunzip(input, &mut output, 0)?;
        output.truncate(count);
        Ok(output)
    }

    pub fn file_size(&self, path: &Path) -> io::Result<u64> {
        let path = path
            .to_str()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "path is not valid UTF-8"))?;
        decimal(|out| self.fs_size(path.as_bytes(), out, 0))
    }

    pub fn unix_ms(&self) -> io::Result<u64> {
        decimal(|out| self.time_unix_ms(b"", out, 0))
    }
}

pub(super) fn sized_output(size: usize) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    resize_output(&mut output, size)?;
    Ok(output)
}

fn resize_output(output: &mut Vec<u8>, size: usize) -> io::Result<()> {
    output
        .try_reserve_exact(size - output.len())
        .map_err(|err| io::Error::new(ErrorKind::OutOfMemory, err))?;
    output.resize(size, 0);
    Ok(())
}

fn transform(
    initial: usize,
    mut call: impl FnMut(&mut [u8]) -> io::Result<usize>,
) -> io::Result<Vec<u8>> {
    let mut output = sized_output(initial)?;
    let count = match call(&mut output) {
        Ok(count) => count,
        Err(err) => {
            let Some(required) = required_capacity(&err) else {
                return Err(err);
            };
            resize_output(&mut output, required)?;
            call(&mut output)?
        }
    };
    output.truncate(count);
    Ok(output)
}

fn utf8(output: Vec<u8>) -> io::Result<String> {
    String::from_utf8(output).map_err(|err| io::Error::new(ErrorKind::InvalidData, err))
}

fn decimal(call: impl FnOnce(&mut [u8]) -> io::Result<usize>) -> io::Result<u64> {
    let mut output = [0; 20];
    let count = call(&mut output)?;
    let digits = &output[..count];
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Err(invalid_reply("invalid v1 decimal output"));
    }
    std::str::from_utf8(digits)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?
        .parse()
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use link_abi::Reply;

    #[test]
    fn allocation_overflow_fails_without_panicking() {
        assert_eq!(
            sized_output(usize::MAX).unwrap_err().kind(),
            ErrorKind::OutOfMemory
        );
        let err = transform(0, |_| {
            super::super::decode_reply(Reply::small(usize::MAX), 0)
        })
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::OutOfMemory);
    }

    #[test]
    fn pure_transform_retries_once_at_exact_size() {
        let mut attempts = Vec::new();
        let result = transform(3, |out| {
            attempts.push(out.len());
            super::super::decode_reply(Reply::small(out.len() + 2), out.len())
        });
        assert_eq!(attempts, [3, 5]);
        assert_eq!(required_capacity(&result.unwrap_err()), Some(7));
    }
}
