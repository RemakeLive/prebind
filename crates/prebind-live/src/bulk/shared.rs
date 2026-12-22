use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};

use prebind::Result;
use rustix::fs::{
    fcntl_add_seals, fcntl_get_seals, fstat, memfd_create, open, openat, FileType, MemfdFlags,
    Mode, OFlags, SealFlags,
};
use rustix::process::{getppid, Pid};
use sha2::{Digest, Sha256};

use super::{invalid, value_len};

const SEALS: SealFlags = SealFlags::WRITE
    .union(SealFlags::GROW)
    .union(SealFlags::SHRINK)
    .union(SealFlags::SEAL);

pub(super) struct Sealed {
    file: File,
    digest: [u8; 32],
}

impl Sealed {
    pub fn new(input: &[u8]) -> Result<Self> {
        value_len(input.len())?;
        let mut file = File::from(memfd_create(
            "prebind-bulk",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        file.write_all(input)?;
        fcntl_add_seals(&file, SEALS)?;
        Ok(Self {
            file,
            digest: Sha256::digest(input).into(),
        })
    }

    pub fn fd(&self) -> u32 {
        self.file.as_raw_fd() as u32
    }

    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
}

pub(super) struct Parent {
    pid: Pid,
    directory: OwnedFd,
}

impl Parent {
    pub fn open() -> Result<Self> {
        let pid = getppid()
            .filter(|pid| pid.as_raw_pid() > 1)
            .ok_or_else(|| invalid("shared bulk input requires a live parent process"))?;
        let path = format!("/proc/{}/fd", pid.as_raw_pid());
        let directory = open(
            path.as_str(),
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self { pid, directory })
    }

    pub fn receive(&self, fd: u32, length: u32, expected: [u8; 32]) -> Result<Vec<u8>> {
        value_len(length as usize)?;
        if fd < 3 || fd > i32::MAX as u32 || getppid() != Some(self.pid) {
            return Err(invalid("invalid bulk parent descriptor"));
        }
        // Pin the inode without opening devices or waiting on FIFOs.
        let inode = openat(
            &self.directory,
            fd.to_string().as_str(),
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        receive_fd(inode, length, expected)
    }
}

fn receive_fd(inode: OwnedFd, length: u32, expected: [u8; 32]) -> Result<Vec<u8>> {
    if FileType::from_raw_mode(fstat(&inode)?.st_mode) != FileType::RegularFile {
        return Err(invalid("bulk shared descriptor is not a regular file"));
    }
    let path = format!("/proc/self/fd/{}", inode.as_raw_fd());
    let file = File::from(open(
        path.as_str(),
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    )?);
    if !fcntl_get_seals(&file)?.contains(SEALS) {
        return Err(invalid("bulk shared input is not fully sealed"));
    }
    if fstat(&file)?.st_size != i64::from(length) {
        return Err(invalid("bulk shared input length does not match"));
    }
    let mut bytes = vec![0; length as usize];
    let mut file = file;
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0; 1])? != 0 || Sha256::digest(&bytes)[..] != expected {
        return Err(invalid("bulk shared input digest or length mismatch"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_immutable_seals_exact_length_and_matching_digest() -> Result<()> {
        let mut incomplete = File::from(memfd_create(
            "unsealed",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        incomplete.write_all(b"body")?;
        fcntl_add_seals(
            &incomplete,
            SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
        )?;
        let pin = |fd| -> Result<OwnedFd> {
            let path = format!("/proc/self/fd/{fd}");
            Ok(open(
                path.as_str(),
                OFlags::PATH | OFlags::CLOEXEC,
                Mode::empty(),
            )?)
        };
        assert!(receive_fd(
            pin(incomplete.as_raw_fd() as u32)?,
            4,
            Sha256::digest(b"body").into()
        )
        .unwrap_err()
        .to_string()
        .contains("not fully sealed"));

        let sealed = Sealed::new(b"body")?;
        assert!(receive_fd(pin(sealed.fd())?, 3, sealed.digest())
            .unwrap_err()
            .to_string()
            .contains("length"));
        assert!(
            receive_fd(pin(sealed.fd())?, 4, Sha256::digest(b"tampered").into())
                .unwrap_err()
                .to_string()
                .contains("digest")
        );
        assert_eq!(receive_fd(pin(sealed.fd())?, 4, sealed.digest())?, b"body");
        Ok(())
    }
}
