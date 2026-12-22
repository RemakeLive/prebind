use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use prebind::{Bytes, Result, Runtime};

use super::{
    chunk_len, extend, input, invalid, value_len, BulkClient, Download, Policy, TransferId,
    CHUNK_SIZE, MAX_INLINE_INPUT, MAX_INLINE_OUTPUT, MAX_VALUE, SMALL,
};

/// One pinned, synchronous bulk service session. No provider paths are inferred.
pub struct Session {
    client: Option<BulkClient>,
    policy: Policy,
    inline_limit: usize,
    last: Option<TransferId>,
    staging: Bytes,
    chunk: Bytes,
}

impl Session {
    pub fn spawn(path: &Path, pin: &str, timeout: Duration, policy: Policy) -> Result<Self> {
        policy.check()?;
        let mut client = BulkClient::resolve(Runtime::spawn(path, pin, timeout)?)?;
        let limits = client.limits()?;
        if limits.value as usize != MAX_VALUE
            || limits.chunk as usize != CHUNK_SIZE
            || limits.inline_input as usize > MAX_INLINE_INPUT
        {
            return Err(invalid("unsupported bulk provider limits"));
        }
        if policy == Policy::Shared && !limits.shared {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "provider did not enable shared bulk input",
            ));
        }
        Ok(Self {
            client: Some(client),
            policy,
            inline_limit: limits.inline_input as usize,
            last: None,
            staging: Bytes::default(),
            chunk: Bytes::default(),
        })
    }

    /// Transform `input` and replace `output` only after a complete response.
    /// A reusable staging buffer avoids per-transfer output allocations after warm-up.
    pub fn transfer(&mut self, input: &[u8], output: &mut Vec<u8>) -> Result<()> {
        let length = value_len(input.len())?;
        if self.policy == Policy::Portable
            && self.inline_limit != 0
            && input.len() <= self.inline_limit
        {
            return self.inline(input, output);
        }
        let mut staging = std::mem::take(&mut self.staging);
        let mut chunk = std::mem::take(&mut self.chunk);
        let result = (|| {
            let mut transfer = if self.policy == Policy::Shared {
                self.shared(input, length)?
            } else {
                let mut upload = self.begin(input.len())?;
                for chunk in input.chunks(CHUNK_SIZE) {
                    upload.write_chunk(chunk)?;
                }
                upload.finish_upload()?;
                upload
            };
            let length = transfer.remaining();
            staging.0.clear();
            while transfer.remaining() != 0 {
                transfer.read_chunk_into(&mut chunk)?;
                extend(&mut staging.0, &chunk, length)?;
            }
            transfer.close()
        })();
        if result.is_ok() {
            std::mem::swap(output, &mut staging.0);
        }
        self.staging = staging;
        self.chunk = chunk;
        result
    }

    /// Start a portable transfer for explicitly managed chunks or cancellation.
    pub fn begin(&mut self, length: usize) -> Result<Transfer<'_>> {
        if self.policy != Policy::Portable {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "chunked upload requires a portable session",
            ));
        }
        let length = value_len(length)?;
        let id = self.client()?.begin(length)?;
        self.accept(id)?;
        Ok(Transfer::new(self, id, length as usize, Phase::Upload))
    }

    fn inline(&mut self, input: &[u8], output: &mut Vec<u8>) -> Result<()> {
        if input.len() <= SMALL {
            let reply = self.client()?.inline_ref(input)?;
            if reply.len() > MAX_INLINE_OUTPUT {
                return self.poison("bulk inline response exceeds negotiated limit");
            }
            output.clear();
            output.extend_from_slice(&reply);
            return Ok(());
        }
        let mut staging = std::mem::take(&mut self.staging);
        let result = self.client()?.inline_into(input, &mut staging);
        if result.is_ok() && staging.len() > MAX_INLINE_OUTPUT {
            return self.poison("bulk inline response exceeds negotiated limit");
        }
        if result.is_ok() {
            std::mem::swap(output, &mut staging.0);
        }
        self.staging = staging;
        result
    }

    #[cfg(target_os = "linux")]
    fn shared(&mut self, input: &[u8], length: u32) -> Result<Transfer<'_>> {
        let sealed = super::shared::Sealed::new(input)?;
        let info = self
            .client()?
            .shared(sealed.fd(), length, sealed.digest())?;
        drop(sealed); // The synchronous reply acknowledges consumption of the input.
        self.accept(info.id)?;
        self.check_length(info)?;
        Ok(Transfer::new(
            self,
            info.id,
            info.length as usize,
            Phase::Download,
        ))
    }

    #[cfg(not(target_os = "linux"))]
    fn shared(&mut self, _: &[u8], _: u32) -> Result<Transfer<'_>> {
        Err(ErrorKind::Unsupported.into())
    }

    fn client(&mut self) -> Result<&mut BulkClient> {
        self.client
            .as_mut()
            .ok_or_else(|| io::Error::new(ErrorKind::BrokenPipe, "bulk session is closed"))
    }

    fn accept(&mut self, id: TransferId) -> Result<()> {
        if id.sequence == 0
            || self
                .last
                .is_some_and(|last| last.session != id.session || last.sequence >= id.sequence)
        {
            return self.poison("provider returned an invalid or stale bulk transfer ID");
        }
        self.last = Some(id);
        Ok(())
    }

    fn check_length(&mut self, info: Download) -> Result<()> {
        if info.length as usize > MAX_VALUE {
            return self.poison("bulk download exceeds 32 MiB");
        }
        Ok(())
    }

    fn poison<T>(&mut self, message: &'static str) -> Result<T> {
        self.client = None;
        Err(invalid(message))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Upload,
    Download,
}

/// A portable upload/download lease. Dropping it tries to cancel the transfer,
/// closing the session if cleanup cannot be acknowledged.
pub struct Transfer<'a> {
    session: &'a mut Session,
    id: TransferId,
    length: usize,
    offset: usize,
    phase: Phase,
    done: bool,
}

impl<'a> Transfer<'a> {
    fn new(session: &'a mut Session, id: TransferId, length: usize, phase: Phase) -> Self {
        Self {
            session,
            id,
            length,
            offset: 0,
            phase,
            done: false,
        }
    }

    pub fn remaining(&self) -> usize {
        self.length - self.offset
    }

    pub fn write_chunk(&mut self, data: &[u8]) -> Result<()> {
        if self.phase != Phase::Upload || data.len() != chunk_len(self.length, self.offset)? {
            return Err(input("wrong bulk upload phase or chunk length"));
        }
        self.session
            .client()?
            .push_ref(self.id, self.offset as u32, data)?;
        self.offset += data.len();
        Ok(())
    }

    pub fn finish_upload(&mut self) -> Result<()> {
        if self.phase != Phase::Upload || self.remaining() != 0 {
            return Err(input("bulk upload is not complete"));
        }
        let info = self.session.client()?.finish(self.id)?;
        if info.id != self.id {
            return self
                .session
                .poison("bulk download does not match its upload ID");
        }
        self.session.check_length(info)?;
        self.phase = Phase::Download;
        self.length = info.length as usize;
        self.offset = 0;
        Ok(())
    }

    /// Read the next exact chunk into a reusable buffer; returns zero at the end.
    pub fn read_chunk_into(&mut self, output: &mut Bytes) -> Result<usize> {
        if self.phase != Phase::Download {
            return Err(input("bulk transfer is not downloading"));
        }
        if self.remaining() == 0 {
            output.0.clear();
            return Ok(0);
        }
        let expected = chunk_len(self.length, self.offset)?;
        self.session
            .client()?
            .pull_into(self.id, self.offset as u32, output)?;
        if output.len() != expected {
            return self
                .session
                .poison("provider returned a wrong bulk chunk length");
        }
        self.offset += expected;
        Ok(expected)
    }

    pub fn close(mut self) -> Result<()> {
        if self.phase != Phase::Download || self.remaining() != 0 {
            return Err(input("bulk download is not complete"));
        }
        self.session.client()?.close(self.id)?;
        self.done = true;
        Ok(())
    }

    pub fn cancel(mut self) -> Result<()> {
        self.cancel_inner()
    }

    fn cancel_inner(&mut self) -> Result<()> {
        self.done = true;
        let result = self.session.client()?.cancel(self.id);
        if result.is_err() {
            self.session.client = None;
        }
        result
    }
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.cancel_inner();
        }
    }
}
