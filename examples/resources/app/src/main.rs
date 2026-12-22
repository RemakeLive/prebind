#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::path::Path;

use prebind_resources::{connect, Audio, Database, Image, Regex, Row};

const PNG: &[u8] = include_bytes!("../../fixtures/sample.png");

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin] = args.as_slice() else {
        return Err(usage());
    };
    let path = Path::new(path);
    let pin = pin.to_str().ok_or_else(usage)?;
    let mut client = connect(path, pin)?;
    {
        let mut db = Database::open(&mut client, ":memory:".into())?;
        db.execute("CREATE TABLE sample (name TEXT)".into(), vec![])?;
        db.execute(
            "INSERT INTO sample VALUES (?1)".into(),
            vec!["typed value".into()],
        )?;
        let rows = db.query("SELECT name, 42, NULL FROM sample".into(), vec![], 4)?;
        assert_eq!(
            rows,
            [Row {
                values: vec![Some("typed value".into()), Some("42".into()), None]
            }]
        );
        db.close()?;
    }
    {
        let mut regex = Regex::compile(&mut client, r"\d+".into())?;
        assert!(regex.test("row 42".into())?);
        assert_eq!(regex.find("row 42".into())?, Some("42".into()));
    }
    {
        let mut image = Image::load(&mut client, PNG.to_vec().into())?;
        image.resize(16, 12)?;
        image.blur(1.25)?;
        let output = image.encode()?;
        assert_eq!(&output[16..24], &[0, 0, 0, 16, 0, 0, 0, 12]);
        image.close()?;
    }
    {
        let mut audio = Audio::load(&mut client, wav().into())?;
        audio.gain(2.0)?;
        let output = audio.encode()?;
        assert_eq!(&output[..4], b"RIFF");
        assert_eq!(&output[44..], &[0xff, 0x7f, 0x00, 0x80]);
    }

    let closed = client.regex_compile("42".into())?;
    client.regex_close(closed.clone())?;
    let previous = client.regex_compile("42".into())?;
    assert_eq!(closed.slot, previous.slot);
    assert_ne!(closed.generation, previous.generation);
    assert!(client.regex_test(closed, "42".into()).is_err());
    let mut invalid = previous.clone();
    invalid.slot = u32::MAX;
    assert!(client.regex_test(invalid, "42".into()).is_err());
    drop(client);

    let mut restarted = connect(path, pin)?;
    let current = restarted.regex_compile("42".into())?;
    assert_ne!(previous.session, current.session);
    assert!(restarted.regex_test(previous, "42".into()).is_err());
    assert!(restarted.regex_test(current.clone(), "42".into())?);
    restarted.regex_close(current)?;
    println!("resources: SQLite, regex, PNG, and WAV passed; stale IDs rejected");
    Ok(())
}

fn usage() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        "usage: prebind-resources-demo PATH PIN",
    )
}

fn wav() -> Vec<u8> {
    let mut wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x04\0\0\0".to_vec();
    wav.extend_from_slice(&30_000_i16.to_le_bytes());
    wav.extend_from_slice(&(-30_000_i16).to_le_bytes());
    wav
}
