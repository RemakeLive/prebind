use std::io::{self, ErrorKind, Write};

use prebind::{binary::BinaryRequest, Bytes, Contract, Result, Service, Value};

use super::{
    chunk_len, extend, input, value_len, Bulk, BulkService, Download, Limits, Policy, TransferId,
    CHUNK_SIZE, MAX_INLINE_INPUT, MAX_INLINE_OUTPUT, MAX_VALUE,
};

/// Transforms memory buffers only. Declare an inline input bound only if every
/// successful transform at that size fits in `MAX_INLINE_OUTPUT`.
pub trait Engine {
    fn inline_limit(&self) -> usize {
        0
    }

    fn transform(&mut self, input: &[u8], output: &mut Output) -> Result<()>;
}

/// Bounded engine output. Writing past the current transform's limit fails.
pub struct Output {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        extend(&mut self.bytes, buf, self.limit)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Create a new bounded provider session. Shared policy also permits portable calls.
pub fn serve(engine: impl Engine, policy: Policy) -> Result<()> {
    prebind::serve(SingleCalls(BulkService(Provider::new(engine, policy)?)))
}

struct SingleCalls<E: Engine>(BulkService<Provider<E>>);

impl<E: Engine> Service for SingleCalls<E> {
    fn contract(&self) -> Contract {
        self.0.contract()
    }

    fn dispatch(&mut self, name: &str, args: Value) -> Result<Value> {
        self.0.dispatch(name, args)
    }

    fn supports_binary(&self) -> bool {
        true
    }

    fn dispatch_typed_into(
        &mut self,
        name: &str,
        request: BinaryRequest<'_>,
        reply: &mut Vec<u8>,
    ) -> Result<()> {
        if request.is_batch() {
            return Err(input("bulk transfers require single calls"));
        }
        self.0.dispatch_typed_into(name, request, reply)
    }
}

/// One active transfer; at most one bounded input and one bounded output.
pub struct Provider<E> {
    engine: E,
    policy: Policy,
    inline_limit: usize,
    session: [u8; 16],
    sequence: u64,
    state: Option<Active>,
    #[cfg(target_os = "linux")]
    parent: Option<super::shared::Parent>,
}

struct Active {
    id: TransferId,
    phase: Phase,
}

enum Phase {
    Upload { length: usize, bytes: Vec<u8> },
    Download { offset: usize, bytes: Vec<u8> },
}

impl<E: Engine> Provider<E> {
    pub fn new(engine: E, policy: Policy) -> Result<Self> {
        policy.check()?;
        let inline_limit = engine.inline_limit();
        if inline_limit > MAX_INLINE_INPUT {
            return Err(input("invalid bulk engine inline limit"));
        }
        let mut session = [0; 16];
        getrandom::fill(&mut session).map_err(|error| io::Error::other(error.to_string()))?;
        #[cfg(target_os = "linux")]
        let parent = if policy == Policy::Shared {
            Some(super::shared::Parent::open()?)
        } else {
            None
        };
        Ok(Self {
            engine,
            policy,
            inline_limit,
            session,
            sequence: 0,
            state: None,
            #[cfg(target_os = "linux")]
            parent,
        })
    }

    fn idle(&self) -> Result<()> {
        if self.state.is_some() {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "a bulk transfer is already active",
            ));
        }
        Ok(())
    }

    fn active(&mut self, id: TransferId) -> Result<&mut Phase> {
        self.state
            .as_mut()
            .filter(|active| active.id == id)
            .map(|active| &mut active.phase)
            .ok_or_else(|| input("unknown or stale bulk transfer ID"))
    }

    fn next_id(&mut self) -> Result<TransferId> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("bulk transfer IDs exhausted"))?;
        Ok(TransferId {
            session: self.session,
            sequence: self.sequence,
        })
    }

    fn transform(&mut self, input: &[u8], limit: usize) -> Result<Vec<u8>> {
        let mut output = Output {
            bytes: Vec::new(),
            limit,
        };
        self.engine.transform(input, &mut output)?;
        Ok(output.bytes)
    }

    fn download(&mut self, id: TransferId, bytes: Vec<u8>) -> Download {
        let length = bytes.len() as u32;
        self.state = Some(Active {
            id,
            phase: Phase::Download { offset: 0, bytes },
        });
        Download { id, length }
    }
}

impl<E: Engine> Bulk for Provider<E> {
    fn limits(&mut self) -> Result<Limits> {
        Ok(Limits {
            value: MAX_VALUE as u32,
            chunk: CHUNK_SIZE as u32,
            inline_input: self.inline_limit as u32,
            shared: self.policy == Policy::Shared,
        })
    }

    fn inline(&mut self, bytes: Bytes) -> Result<Bytes> {
        self.idle()?;
        if self.inline_limit == 0 || bytes.len() > self.inline_limit {
            return Err(input("bulk input exceeds negotiated inline limit"));
        }
        self.transform(&bytes, MAX_INLINE_OUTPUT).map(Bytes::from)
    }

    fn begin(&mut self, length: u32) -> Result<TransferId> {
        self.idle()?;
        value_len(length as usize)?;
        let id = self.next_id()?;
        self.state = Some(Active {
            id,
            phase: Phase::Upload {
                length: length as usize,
                bytes: Vec::new(),
            },
        });
        Ok(id)
    }

    fn push(&mut self, id: TransferId, offset: u32, chunk: Bytes) -> Result<()> {
        let Phase::Upload { length, bytes } = self.active(id)? else {
            return Err(input("bulk transfer is not uploading"));
        };
        if offset as usize != bytes.len() || chunk.len() != chunk_len(*length, bytes.len())? {
            return Err(input("wrong bulk upload offset or chunk length"));
        }
        extend(bytes, &chunk, *length)
    }

    fn finish(&mut self, id: TransferId) -> Result<Download> {
        match self.active(id)? {
            Phase::Upload { length, bytes } if *length == bytes.len() => {}
            _ => return Err(input("bulk upload is not complete")),
        }
        let Some(Active {
            phase: Phase::Upload { bytes, .. },
            ..
        }) = self.state.take()
        else {
            unreachable!()
        };
        let output = self.transform(&bytes, MAX_VALUE)?;
        Ok(self.download(id, output))
    }

    fn pull(&mut self, id: TransferId, offset: u32) -> Result<Bytes> {
        let Phase::Download {
            offset: next,
            bytes,
        } = self.active(id)?
        else {
            return Err(input("bulk transfer is not downloading"));
        };
        if offset as usize != *next {
            return Err(input("wrong bulk download offset"));
        }
        let end = *next + chunk_len(bytes.len(), *next)?;
        let chunk = bytes[*next..end].to_vec();
        *next = end;
        Ok(chunk.into())
    }

    fn close(&mut self, id: TransferId) -> Result<()> {
        match self.active(id)? {
            Phase::Download { offset, bytes } if *offset == bytes.len() => self.cancel(id),
            _ => Err(input("bulk download is not complete")),
        }
    }

    fn cancel(&mut self, id: TransferId) -> Result<()> {
        if self.state.is_none()
            && id.sequence != 0
            && id.sequence == self.sequence
            && id.session == self.session
        {
            return Ok(());
        }
        self.active(id)?;
        self.state = None;
        Ok(())
    }

    fn shared(&mut self, fd: u32, length: u32, digest: [u8; 32]) -> Result<Download> {
        self.idle()?;
        #[cfg(target_os = "linux")]
        if let Some(parent) = &self.parent {
            let input = parent.receive(fd, length, digest)?;
            let id = self.next_id()?;
            let output = self.transform(&input, MAX_VALUE)?;
            return Ok(self.download(id, output));
        }
        let _ = (fd, length, digest);
        Err(io::Error::new(
            ErrorKind::Unsupported,
            "shared bulk input is not enabled on this provider",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OverflowsOnce(bool);

    impl Engine for OverflowsOnce {
        fn inline_limit(&self) -> usize {
            1
        }

        fn transform(&mut self, input: &[u8], output: &mut Output) -> Result<()> {
            if std::mem::take(&mut self.0) {
                let chunk = vec![0; CHUNK_SIZE];
                for _ in 0..=output.limit / CHUNK_SIZE {
                    output.write_all(&chunk)?;
                }
            }
            output.write_all(input)
        }
    }

    #[test]
    fn max_output_overflow_clears_slot_and_next_transfer_works() -> Result<()> {
        let mut provider = Provider::new(OverflowsOnce(true), Policy::Portable)?;
        let id = provider.begin(MAX_VALUE as u32)?;
        provider.cancel(id)?;
        let id = provider.begin(1)?;
        provider.push(id, 0, vec![42].into())?;
        assert_eq!(
            provider.finish(id).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        provider.cancel(id)?;
        let next = provider.begin(1)?;
        provider.push(next, 0, vec![42].into())?;
        assert_eq!(provider.finish(next)?.length, 1);
        assert_eq!(provider.pull(next, 0)?.as_ref(), &[42]);
        provider.close(next)?;
        Ok(())
    }
}
