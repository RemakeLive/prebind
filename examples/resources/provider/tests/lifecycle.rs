#![forbid(unsafe_code)]

use std::path::Path;

use prebind::{Bytes, Result};
use prebind_resources::{connect, Image, ResourcesClient, MAX_RESOURCES};

const PNG: &[u8] = include_bytes!("../../fixtures/sample.png");

fn png() -> Bytes {
    PNG.to_vec().into()
}

fn check_slot_reuse(client: &mut ResourcesClient) -> Result<()> {
    for iteration in 0..384 {
        let handle = Image::load(client, png())?;
        if iteration % 2 == 0 {
            handle.close()?;
        } else {
            drop(handle);
        }
    }
    let ids = (0..MAX_RESOURCES)
        .map(|_| client.image_load(png()))
        .collect::<Result<Vec<_>>>()?;
    assert!(
        client.image_load(png()).is_err(),
        "the exact slot limit must hold"
    );
    for id in ids {
        client.image_close(id.clone())?;
        assert!(client.image_encode(id).is_err());
    }
    Ok(())
}

#[test]
fn pinned_resource_slots_are_reclaimed_after_close_drop_and_restart() -> Result<()> {
    let path = Path::new(env!("CARGO_BIN_EXE_prebind-resources-provider"));
    let pin = prebind::digest(path)?;
    let mut client = connect(path, &pin)?;
    check_slot_reuse(&mut client)?;
    let stale = client.image_load(png())?;
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{kill_process, Pid, Signal};

        let pid = client
            .runtime_mut()
            .provider_pid()
            .and_then(|pid| i32::try_from(pid).ok())
            .and_then(Pid::from_raw)
            .expect("live child");
        kill_process(pid, Signal::KILL)?;
        assert!(client.image_encode(stale.clone()).is_err());
        assert!(client.runtime_mut().provider_pid().is_none());
    }
    drop(client);
    let mut recovered = connect(path, &pin)?;
    let fresh = recovered.image_load(png())?;
    assert_ne!(stale.session, fresh.session);
    assert!(recovered.image_encode(stale).is_err());
    assert!(recovered
        .image_encode(fresh.clone())?
        .starts_with(b"\x89PNG\r\n\x1a\n"));
    recovered.image_close(fresh)?;
    check_slot_reuse(&mut recovered)
}
