#![forbid(unsafe_code)]

use std::hint::black_box;
use std::io;
use std::path::Path;
use std::time::Instant;

use prebind_resources::{connect, Database, Image, Regex};

fn sample<T>(label: &str, mut call: impl FnMut() -> io::Result<T>) -> io::Result<()> {
    for round in 0..=12 {
        let start = Instant::now();
        for _ in 0..64 {
            black_box(call()?);
        }
        let elapsed = start.elapsed().as_nanos();
        if round > 0 {
            println!("{label},{round},64,{elapsed}");
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [exe, pin] = args.as_slice() else {
        return Err(io::Error::other("expected PATH PIN"));
    };
    let mut client = connect(Path::new(exe), pin)?;
    println!("case,round,calls,ns");
    {
        let mut db = Database::open(&mut client, ":memory:".into())?;
        db.execute("CREATE TABLE sample (value TEXT)".into(), vec![])?;
        db.execute(
            "INSERT INTO sample VALUES (?1)".into(),
            vec!["hello".into()],
        )?;
        let mut select = || {
            db.query(
                "SELECT value FROM sample WHERE rowid = ?1".into(),
                vec!["1".into()],
                1,
            )
        };
        assert_eq!(select()?[0].values[0].as_deref(), Some("hello"));
        sample("query", select)?;
    }
    {
        let mut regex = Regex::compile(&mut client, "^item-[0-9]+$".into())?;
        assert!(regex.test("item-1234".into())?);
        sample("regex", || regex.test(black_box("item-1234").into()))?;
    }
    let png = include_bytes!("../../../../examples/resources/fixtures/sample.png");
    let mut image = Image::load(&mut client, png.to_vec().into())?;
    image.resize(16, 12)?;
    image.blur(1.25)?;
    let encoded = image.encode()?;
    assert_eq!(&encoded[16..24], &[0, 0, 0, 16, 0, 0, 0, 12]);
    sample("encode-resident", || image.encode())?;
    image.close()?;
    sample("load-resize-blur-encode-close", || {
        let mut image = Image::load(&mut client, png.to_vec().into())?;
        image.resize(16, 12)?;
        image.blur(1.25)?;
        let result = image.encode()?;
        image.close()?;
        Ok(result)
    })
}
