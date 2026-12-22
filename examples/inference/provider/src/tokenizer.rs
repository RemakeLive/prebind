use std::env;
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::PathBuf;

use prebind::distribution::{hash, valid_pin};
use prebind::Result;
use tokenizers::Tokenizer;

use crate::engine;

const MAX_TOKENIZER: u64 = 16 * 1024 * 1024;
const MAX_TEXT: usize = 16 * 1024;
const MAX_IDS: usize = 4096;

#[derive(Default)]
pub(super) struct Config {
    pub(super) path: Option<PathBuf>,
    pub(super) pin: Option<String>,
}

impl Config {
    pub(super) fn from_env() -> Self {
        Self {
            path: env::var_os("PREBIND_INFERENCE_TOKENIZER").map(PathBuf::from),
            pin: env::var("PREBIND_INFERENCE_TOKENIZER_SHA256").ok(),
        }
    }

    fn open(&self) -> Result<Tokenizer> {
        let (Some(path), Some(pin)) = (&self.path, &self.pin) else {
            return Err(denied(
                "Tokenizer access denied; path and SHA-256 pin are required",
            ));
        };
        if !valid_pin(pin) {
            return Err(denied("Tokenizer requires a valid SHA-256 pin"));
        }
        engine::regular(path).map_err(|_| {
            denied("Tokenizer requires an absolute local regular file without symlinks")
        })?;
        let file = File::open(path).map_err(|_| denied("Could not open the pinned tokenizer"))?;
        let info = file
            .metadata()
            .map_err(|_| denied("Could not inspect the pinned tokenizer"))?;
        if !info.is_file() {
            return Err(denied("Tokenizer requires a regular file"));
        }
        if info.len() > MAX_TOKENIZER {
            return Err(invalid("Tokenizer JSON exceeds 16 MiB"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_TOKENIZER + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| denied("Could not read the pinned tokenizer"))?;
        if bytes.len() as u64 > MAX_TOKENIZER {
            return Err(invalid("Tokenizer JSON exceeds 16 MiB"));
        }
        if !hash(&bytes).eq_ignore_ascii_case(pin) {
            return Err(denied("Tokenizer pin mismatch"));
        }
        let tokenizer =
            Tokenizer::from_bytes(&bytes).map_err(|_| invalid("Invalid tokenizer JSON"))?;
        if tokenizer.get_truncation().is_some() || tokenizer.get_padding().is_some() {
            return Err(invalid(
                "Tokenizer truncation and padding are not supported",
            ));
        }
        Ok(tokenizer)
    }
}

pub(super) enum Session {
    Pending(Config),
    Ready(Box<Tokenizer>),
    Failed(ErrorKind),
}

impl Session {
    pub(super) fn new(config: Config) -> Self {
        Self::Pending(config)
    }

    fn tokenizer(&mut self) -> Result<&Tokenizer> {
        if let Self::Pending(config) = self {
            match config.open() {
                Ok(tokenizer) => *self = Self::Ready(Box::new(tokenizer)),
                Err(error) => {
                    *self = Self::Failed(error.kind());
                    return Err(error);
                }
            }
        }
        match self {
            Self::Ready(tokenizer) => Ok(tokenizer),
            Self::Failed(kind) => Err(io::Error::new(*kind, "Tokenizer session is unavailable")),
            Self::Pending(_) => unreachable!(),
        }
    }

    pub(super) fn encode(&mut self, text: &str) -> Result<Vec<u32>> {
        if text.len() > MAX_TEXT {
            return Err(input("Tokenizer input exceeds 16 KiB of text"));
        }
        let encoded = self
            .tokenizer()?
            .encode_fast(text, false)
            .map_err(|_| invalid("Could not tokenize text"))?;
        if encoded.len() > MAX_IDS {
            return Err(invalid("Tokenizer output exceeds 4096 token IDs"));
        }
        Ok(encoded.get_ids().to_vec())
    }

    pub(super) fn decode(&mut self, ids: &[u32]) -> Result<String> {
        if ids.len() > MAX_IDS {
            return Err(input("Tokenizer input exceeds 4096 token IDs"));
        }
        let tokenizer = self.tokenizer()?;
        let mut token_bytes = 0usize;
        for &id in ids {
            let token = tokenizer
                .id_to_token(id)
                .ok_or_else(|| input("Unknown tokenizer ID"))?;
            token_bytes = token_bytes.saturating_add(token.len());
            if token_bytes > MAX_TEXT {
                return Err(input("Tokenizer input exceeds 16 KiB of token text"));
            }
        }
        let text = tokenizer
            .decode(ids, false)
            .map_err(|_| invalid("Could not detokenize IDs"))?;
        if text.len() > MAX_TEXT {
            return Err(invalid("Tokenizer output exceeds 16 KiB of text"));
        }
        Ok(text)
    }
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

fn input(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}
