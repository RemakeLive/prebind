#![forbid(unsafe_code)]

use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::time::Duration;

use flate2::read::GzDecoder;
use prebind::{Bytes, Runtime};
use prebind_live::bulk::{
    Buffer, BulkClient, Policy, Session, CHUNK_SIZE, MAX_INLINE_INPUT, MAX_VALUE,
};

const IDENTITY: &str = env!("CARGO_BIN_EXE_live-bulk");
const GZIP: &str = env!("CARGO_BIN_EXE_live-bulk-gzip");
const DEADLINE: Duration = Duration::from_secs(10);

fn session(binary: &str, policy: Policy) -> io::Result<Session> {
    let path = Path::new(binary);
    Session::spawn(path, &prebind::digest(path)?, DEADLINE, policy)
}

fn raw(binary: &str) -> io::Result<BulkClient> {
    let path = Path::new(binary);
    BulkClient::resolve(Runtime::spawn(path, &prebind::digest(path)?, DEADLINE)?)
}

#[test]
fn empty_inline_medium_and_chunked_values_roundtrip_and_reuse() -> io::Result<()> {
    let mut bulk = session(IDENTITY, Policy::Portable)?;
    let body: Vec<_> = (0..3 * 1024 * 1024 + 17).map(|i| (i % 251) as u8).collect();
    let mut output = vec![5; 128];
    for length in [
        0,
        13,
        4096,
        4097,
        MAX_INLINE_INPUT,
        MAX_INLINE_INPUT + 1,
        body.len(),
        1,
    ] {
        bulk.transfer(&body[..length], &mut output)?;
        assert_eq!(output, body[..length]);
    }
    let length = 65536;
    bulk.transfer(&body[..length], &mut output)?;
    let a = output.as_ptr();
    bulk.transfer(&body[..length], &mut output)?;
    let b = output.as_ptr();
    bulk.transfer(&body[..length], &mut output)?;
    assert_eq!(output.as_ptr(), a);
    assert_ne!(a, b);
    Ok(())
}

#[test]
fn pinned_gzip_transforms_values_across_inline_and_chunked_paths() -> io::Result<()> {
    let mut gzip = session(GZIP, Policy::Portable)?;
    let body: Vec<_> = (0..4 * 1024 * 1024 + 9).map(|i| (i % 251) as u8).collect();
    let mut compressed = Vec::new();
    for input in [&[][..], &body[..13], &body[..MAX_INLINE_INPUT], &body] {
        gzip.transfer(input, &mut compressed)?;
        let mut decoded = Vec::new();
        GzDecoder::new(compressed.as_slice()).read_to_end(&mut decoded)?;
        assert_eq!(decoded, input);
    }
    let err = session(GZIP, Policy::Shared).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
    Ok(())
}

#[test]
fn cancel_drop_and_reuse_do_not_leak_transfer_slots() -> io::Result<()> {
    let mut bulk = session(IDENTITY, Policy::Portable)?;
    assert!(bulk.begin(MAX_VALUE + 1).is_err());
    let mut chunk = Bytes::default();
    for _ in 0..8 {
        let mut upload = bulk.begin(CHUNK_SIZE + 1)?;
        assert!(upload.write_chunk(&[0; 12]).is_err());
        upload.write_chunk(&vec![7; CHUNK_SIZE])?;
        upload.cancel()?;

        let mut upload = bulk.begin(7)?;
        upload.write_chunk(b"example")?;
        upload.finish_upload()?;
        assert_eq!(upload.read_chunk_into(&mut chunk)?, 7);
        assert_eq!(chunk.as_ref(), b"example");
        drop(upload);
    }
    let mut empty = bulk.begin(0)?;
    empty.finish_upload()?;
    assert_eq!(empty.read_chunk_into(&mut chunk)?, 0);
    empty.close()?;
    Ok(())
}

#[test]
fn bad_lengths_order_and_stale_handles_fail_closed_and_provider_recovers() -> io::Result<()> {
    let mut api = raw(IDENTITY)?;
    assert!(api.begin((MAX_VALUE + 1) as u32).is_err());
    assert!(api
        .begin_many(vec![(1,), (2,)])
        .unwrap_err()
        .to_string()
        .contains("require single calls"));
    let id = api.begin(CHUNK_SIZE as u32 + 1)?;
    assert!(api.begin(1).is_err());
    assert!(api.push_ref(id, 1, &vec![0; CHUNK_SIZE]).is_err());
    assert!(api.push_ref(id, 0, &[0]).is_err());
    assert!(api.finish(id).is_err());
    api.push_ref(id, 0, &vec![0; CHUNK_SIZE])?;
    assert!(api.push_ref(id, 0, &vec![0; CHUNK_SIZE]).is_err());
    api.push_ref(id, CHUNK_SIZE as u32, &[9])?;
    let output = api.finish(id)?;
    assert_eq!(output.id, id);
    assert_eq!(output.length, CHUNK_SIZE as u32 + 1);
    assert!(api.close(id).is_err());
    assert!(api.pull(id, CHUNK_SIZE as u32).is_err());
    assert_eq!(api.pull(id, 0)?.len(), CHUNK_SIZE);
    assert!(api.pull(id, 0).is_err());
    assert_eq!(api.pull(id, CHUNK_SIZE as u32)?.as_ref(), &[9]);
    api.close(id)?;
    assert!(api.pull(id, 0).is_err());
    api.cancel(id)?;
    drop(api);

    let mut restarted = raw(IDENTITY)?;
    let current = restarted.begin(1)?;
    assert_eq!(current.sequence, id.sequence);
    assert_ne!(current.session, id.session);
    assert!(restarted.push_ref(id, 0, &[0]).is_err());
    restarted.cancel(current)?;
    let next = restarted.begin(0)?;
    assert!(restarted.cancel(current).is_err());
    assert_eq!(restarted.finish(next)?.length, 0);
    restarted.close(next)
}

#[test]
fn file_buffer_never_overwrites_and_pins_are_checked_before_use() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("buffer.bin");
    let buffer = Buffer::from_bytes(b"bytes")?;
    buffer.save(&path)?;
    assert_eq!(
        buffer.save(&path).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(Buffer::from_file(&path)?.into_vec(), b"bytes");
    std::fs::File::options()
        .write(true)
        .open(&path)?
        .set_len((MAX_VALUE + 1) as u64)?;
    assert!(Buffer::from_file(&path).is_err());
    assert!(Buffer::from_file(temp.path()).is_err());
    let err = Session::spawn(
        Path::new(IDENTITY),
        &"0".repeat(64),
        DEADLINE,
        Policy::Portable,
    )
    .err()
    .unwrap();
    assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn sealed_shared_input_roundtrips_without_using_portable_uploads() -> io::Result<()> {
    let mut bulk = session(IDENTITY, Policy::Shared)?;
    assert_eq!(bulk.begin(0).err().unwrap().kind(), ErrorKind::Unsupported);
    let mut output = Vec::new();
    bulk.transfer(&[], &mut output)?;
    assert!(output.is_empty());
    let bytes = vec![153; 2 * 1024 * 1024 + 9];
    bulk.transfer(&bytes, &mut output)?;
    assert_eq!(output, bytes);
    bulk.transfer(b"shorter", &mut output)?;
    assert_eq!(output, b"shorter");
    let mut api = raw(IDENTITY)?;
    assert!(api.shared(0, 1, [0; 32]).is_err());
    assert!(api.shared(u32::MAX, 1, [0; 32]).is_err());
    assert!(api.shared(3, (MAX_VALUE + 1) as u32, [0; 32]).is_err());
    assert_eq!(api.inline_ref(b"still ready")?.as_ref(), b"still ready");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
#[test]
fn shared_policy_is_rejected_before_launch_on_non_linux() {
    let error = Session::spawn(Path::new("not-a-provider"), "", DEADLINE, Policy::Shared)
        .err()
        .unwrap();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}
