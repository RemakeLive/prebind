#![forbid(unsafe_code)]

#[path = "../src/contract.rs"]
pub mod contract;
mod fixtures;

use std::io;
use std::path::Path;
use std::time::Duration;

#[test]
fn pinned_services_calls_can_share_one_session_after_errors() -> io::Result<()> {
    let exe = Path::new(env!("CARGO_BIN_EXE_prebind-services-provider"));
    let runtime = prebind::Runtime::spawn(exe, &prebind::digest(exe)?, Duration::from_secs(5))?;
    let mut api = contract::ServicesClient::resolve(runtime)?;
    assert_eq!(
        api.http_local_echo_ref(b"local echo")?.as_ref(),
        b"local echo"
    );
    assert_eq!(api.sqlx_group_totals(vec![-3, 10, 10, -3])?, 14);
    assert!(api.zip_pack_ref("../bad", b"invalid").is_err());
    let zip = api.zip_pack_ref("safe.txt", b"stored")?;
    assert_eq!(api.zip_read_ref(&zip, "safe.txt")?.as_ref(), b"stored");
    let sample = include_bytes!("../../../resources/fixtures/sample.png");
    assert!(api
        .photo_thumbnail_ref(sample, 2, 2)?
        .starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(api.audio_peak_ref(&fixtures::wav())?, 0.5);
    assert!(api.notify_roundtrip_ref(b"private fixture")?);
    assert_eq!(
        api.http_local_echo_ref(b"next call")?.as_ref(),
        b"next call"
    );
    Ok(())
}
