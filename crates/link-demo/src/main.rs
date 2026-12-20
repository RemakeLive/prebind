#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use link::{json, Registry, Result};
use link_catalog::{CatalogClient, ReadRequest, SystemFamily};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn exercise(api: &mut CatalogClient) -> Result<()> {
    let path = std::env::temp_dir().join(format!("link-demo-{}.txt", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let fixture = Fixture(path);
    file.write_all(b"rust link")?;
    drop(file);
    let path = fixture
        .0
        .to_str()
        .ok_or(ErrorKind::InvalidInput)?
        .to_owned();
    assert_eq!(
        api.path_basename("dir/note.txt".into())?.as_deref(),
        Some("note.txt")
    );
    assert_eq!(
        api.path_basenames(vec!["/".into(), "dir/note.txt".into()])?,
        [None, Some("note.txt".into())]
    );
    assert_eq!(
        api.path_extension("dir/note.txt".into())?.as_deref(),
        Some("txt")
    );
    assert_eq!(
        api.path_parent("dir/note.txt".into())?.as_deref(),
        Some("dir")
    );
    assert_eq!(
        api.path_stem("dir/note.txt".into())?.as_deref(),
        Some("note")
    );
    assert_eq!(api.fs_read(path.clone(), 5, 16)?, b"link");
    assert!(api.fs_read(path.clone(), 20, 16)?.is_empty());
    assert!(api.fs_read(path.clone(), u64::MAX, 1).is_err());
    assert_eq!(api.fs_size(path.clone())?, 9);
    assert_eq!(
        api.read_request(ReadRequest {
            path,
            offset: 0,
            limit: 4
        })?,
        b"rust"
    );
    assert_eq!(api.text_upper("Straße".into())?, "STRASSE");
    assert_eq!(api.text_lower("ÉCHO".into())?, "écho");
    assert_eq!(api.text_trim(" \r\nlinks\t ".into())?, "links");
    assert_eq!(api.bytes_reverse(vec![0, 255, 8])?, [8, 255, 0]);
    assert_eq!(api.bytes_len(b"bytes".to_vec())?, 5);
    assert_eq!(api.hex_encode(vec![0xfa, 0xce])?, "face");
    assert_eq!(api.hex_decode("face".into())?, [0xfa, 0xce]);
    assert!(api.hex_decode("x".into()).is_err());
    assert_eq!(api.base64_encode(b"link".to_vec())?, "bGluaw==");
    assert_eq!(api.base64_decode("bGluaw==".into())?, b"link");
    assert!(api.base64_decode("???".into()).is_err());
    let hash = api.sha256(b"abc".to_vec())?;
    assert_eq!(
        api.hex_encode(hash)?,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let compressed = api.gzip(vec![b'a'; 1024])?;
    assert!(api.gunzip(compressed.clone(), 1023).is_err());
    assert_eq!(api.gunzip(compressed, 1024)?, vec![b'a'; 1024]);
    let rendered = api.json_basenames(r#"{"paths":["dir/note.txt","/"]}"#.into())?;
    assert_eq!(
        link::serde_json::from_str::<link::Value>(&rendered)?,
        json!({"names":["note.txt",null]})
    );
    assert!(api.time_unix_ms()? > 0);
    assert_eq!(api.os_name()?, std::env::consts::OS);
    assert_eq!(api.arch_name()?, std::env::consts::ARCH);
    let info = api.system_info()?;
    assert_eq!(
        info.family,
        if cfg!(windows) {
            SystemFamily::Windows
        } else {
            SystemFamily::Linux
        }
    );
    assert_eq!(info.architecture, std::env::consts::ARCH);
    assert_eq!(api.url_encode(b"a b/?".to_vec())?, "a%20b%2F%3F");
    assert_eq!(api.url_decode("a%20b%2F%3F".into())?, b"a b/?");
    assert!(api.url_decode("%f".into()).is_err());
    let runtime = api.runtime_mut();
    assert!(runtime.call("unknown", json!({})).is_err());
    assert!(runtime.call("bytes_len", json!({"bytes":[256]})).is_err());
    assert_eq!(
        runtime.call("bytes_len", json!({"bytes":[0,255]}))?,
        json!(2)
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let (Some(path), Some(pin), None) = (args.next(), args.next(), args.next()) else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: link-demo PATH SHA256",
        ));
    };
    let path = Path::new(&path);
    let pin = pin.to_str().ok_or(ErrorKind::InvalidInput)?;
    let timeout = Duration::from_secs(5);
    let mut registry = Registry::default();
    registry.register("catalog", 1, path, pin)?;
    let wrong = if pin.starts_with('0') { "1" } else { "0" };
    let bad = format!("{wrong}{}", &pin[1..]);
    let mut rejected = Registry::default();
    rejected.register("catalog", 1, path, &bad)?;
    assert!(
        matches!(rejected.dynamic("catalog", 1, timeout), Err(e) if e.kind() == ErrorKind::PermissionDenied)
    );
    let mut api = registry.resolve::<CatalogClient>(timeout)?;
    exercise(&mut api)?;
    println!("catalog conformance passed: 27 typed methods, dynamic calls, and pin rejection");
    Ok(())
}
