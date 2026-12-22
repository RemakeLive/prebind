#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

pub mod studio {
    include!(env!("PREBIND_STUDIO_BINDINGS"));
}

fn main() -> prebind::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin] = args.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: prebind-studio-demo EXE PIN",
        ));
    };
    let mut api = studio::StudioClient::resolve(prebind::Runtime::spawn(
        Path::new(path),
        pin.to_str().ok_or(ErrorKind::InvalidInput)?,
        Duration::from_secs(10),
    )?)?;
    let mut db = studio::Database::open(&mut api, ":memory:".into())?;
    let values = vec![
        studio::Cell::Null,
        studio::Cell::Integer(-8),
        studio::Cell::Real(1.25),
        studio::Cell::Text("Renée 🦀".into()),
        studio::Cell::Blob(prebind::Bytes(vec![0, 255])),
    ];
    let rows = db.query("SELECT ?1,?2,?3,?4,?5".into(), values.clone(), 1)?;
    assert_eq!(rows, [values]);
    db.close()?;
    let mut image = studio::Image::load(
        &mut api,
        include_bytes!("../../../resources/fixtures/sample.png")
            .to_vec()
            .into(),
    )?;
    image.resize(16, 12)?;
    image.blur(0.5)?;
    let png = image.encode()?;
    image.close()?;
    assert_eq!(&png.as_ref()[16..24], &[0, 0, 0, 16, 0, 0, 0, 12]);
    let mut regex = studio::Regex::compile(&mut api, r"\d+".into())?;
    assert_eq!(regex.find("sample42".into())?, Some("42".into()));
    println!("studio: five typed SQLite cells, 16×12 PNG, regex=42");
    Ok(())
}
