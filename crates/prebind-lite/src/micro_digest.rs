use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use hmac_sha256::Hash;

fn hex(bytes: [u8; 32]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        hex.push(char::from(DIGITS[usize::from(byte >> 4)]));
        hex.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    hex
}

/// Digest a file for explicit pinning; computing this does not establish trust.
pub fn digest(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Hash::new();
    let mut buffer = [0; 8192];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(size) => hash.update(&buffer[..size]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(hex(hash.finalize()))
}

/// Hash bytes already held in memory with the same pinned SHA-256 digest.
pub(crate) fn hash_bytes(bytes: &[u8]) -> String {
    hex(Hash::hash(bytes))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use sha2::{Digest, Sha256};

    use super::*;

    fn check(bytes: &[u8], expected: &str) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(bytes)?;
        file.flush()?;
        assert_eq!(digest(file.path())?, expected);
        assert_eq!(hash_bytes(bytes), expected);
        Ok(())
    }

    #[test]
    fn known_answers_and_file_chunk_boundaries_match_sha2() -> io::Result<()> {
        check(
            b"",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        )?;
        check(
            b"abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        )?;
        let bytes: Vec<_> = (0..33000).map(|i| (i * 113 % 251) as u8).collect();
        for size in [55, 56, 63, 64, 65, 8191, 8192, 8193, 16384, bytes.len()] {
            check(
                &bytes[..size],
                &format!("{:x}", Sha256::digest(&bytes[..size])),
            )?;
        }
        Ok(())
    }
}
