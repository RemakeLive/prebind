use std::fs::File;
use std::io;
use std::path::Path;

use sha2::{Digest, Sha256};

/// Digest a file for explicit pinning; computing this does not establish trust.
pub fn digest(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// Hash bytes already held in memory with the same pinned SHA-256 digest.
pub(crate) fn hash_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
