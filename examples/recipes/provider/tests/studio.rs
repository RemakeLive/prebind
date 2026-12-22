#![forbid(unsafe_code)]

use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use prebind_studio_provider::{direct, Audio, Cell, Database, Image, Regex, Studio, StudioClient};

const PNG: &[u8] = include_bytes!("../../../resources/fixtures/sample.png");

fn connect() -> prebind::Result<StudioClient> {
    let path = Path::new(env!("CARGO_BIN_EXE_prebind-studio-provider"));
    StudioClient::resolve(prebind::Runtime::spawn(
        path,
        &prebind::digest(path)?,
        Duration::from_secs(10),
    )?)
}

#[test]
fn one_generated_api_runs_all_engines_over_direct_and_pinned_ipc() -> prebind::Result<()> {
    exercise(&mut direct())?;
    exercise(&mut connect()?)
}

fn exercise(api: &mut impl Studio) -> prebind::Result<()> {
    let mut db = Database::open(api, ":memory:".into())?;
    db.execute("CREATE TABLE test (a,b,c,d,e)".into(), vec![])?;
    let cells = vec![
        Cell::Null,
        Cell::Integer(i64::MIN),
        Cell::Real(-1.25),
        Cell::Text("Renée 🦀".into()),
        Cell::Blob(vec![0, 255, 42].into()),
    ];
    assert_eq!(
        db.execute(
            "INSERT INTO test VALUES (?1,?2,?3,?4,?5)".into(),
            cells.clone()
        )?,
        1
    );
    assert_eq!(
        db.query(
            "SELECT * FROM test WHERE e=?1".into(),
            vec![cells[4].clone()],
            1
        )?,
        [cells]
    );
    assert!(db
        .query("SELECT ?1".into(), vec![Cell::Real(f64::NAN)], 1)
        .is_err());
    assert_eq!(
        db.query("SELECT count(*) FROM test".into(), vec![], 1)?,
        [vec![Cell::Integer(1)]]
    );
    db.close()?;

    let mut image = Image::load(api, PNG.to_vec().into())?;
    assert!(image.resize(0, 4).is_err());
    image.resize(8, 4)?;
    image.blur(0.75)?;
    assert_eq!(&image.encode()?.as_ref()[16..24], &[0, 0, 0, 8, 0, 0, 0, 4]);
    image.close()?;

    for _ in 0..40 {
        let mut regex = Regex::compile(api, "[0-9]+".into())?;
        assert!(regex.test("42".into())?);
        assert_eq!(regex.find("a42".into())?, Some("42".into()));
        // More than one pool's slot limit: Drop must return each slot.
    }
    let mut audio = Audio::load(api, wav().into())?;
    audio.gain(2.0)?;
    assert_eq!(&audio.encode()?.as_ref()[44..46], &i16::MAX.to_le_bytes());
    audio.close()?;

    let (url, thread) = loopback()?;
    let result = api.http_get(url);
    thread.join().expect("loopback fixture thread")?;
    assert_eq!(result?.as_ref(), b"local");
    Ok(())
}

#[test]
fn ids_are_rejected_after_close_reuse_and_process_restart() -> prebind::Result<()> {
    let mut api = connect()?;
    let closed = api.db_open(":memory:".into())?;
    api.db_close(closed.clone())?;
    let stale = api.db_open(":memory:".into())?;
    assert_eq!(closed.slot, stale.slot);
    assert_ne!(closed.generation, stale.generation);
    assert!(api.db_query(closed, "SELECT 1".into(), vec![], 1).is_err());
    drop(api);
    let mut api = connect()?;
    let fresh = api.db_open(":memory:".into())?;
    assert_ne!(stale.session, fresh.session);
    assert!(api.db_close(stale).is_err());
    api.db_close(fresh)
}

fn wav() -> Vec<u8> {
    let mut wav = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0".to_vec();
    wav.extend(30_000_i16.to_le_bytes());
    wav
}

fn loopback() -> io::Result<(String, thread::JoinHandle<io::Result<()>>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/fixture", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(6);
        let (mut conn, _) = loop {
            match listener.accept() {
                Ok(conn) => break conn,
                Err(err)
                    if err.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(err) => return Err(err),
            }
        };
        conn.set_read_timeout(Some(Duration::from_secs(2)))?;
        conn.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut reader = BufReader::new(&mut conn);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        assert_eq!(line, "GET /fixture HTTP/1.1\r\n");
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                break;
            }
        }
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nlocal")
    });
    Ok((url, worker))
}
