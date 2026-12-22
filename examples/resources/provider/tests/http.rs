#![forbid(unsafe_code)]

use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

fn serve_once(response: Vec<u8>) -> io::Result<(String, thread::JoinHandle<io::Result<()>>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/fixture", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(6);
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(peer) => break peer,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        {
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            assert_eq!(line, "GET /fixture HTTP/1.1\r\n");
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                    break;
                }
            }
        }
        stream.write_all(&response)
    });
    Ok((url, server))
}

#[test]
fn pinned_child_gets_only_the_loopback_response_and_enforces_limits() -> io::Result<()> {
    let path = Path::new(env!("CARGO_BIN_EXE_prebind-resources-provider"));
    let mut client = prebind_resources::connect(path, &prebind::digest(path)?)?;
    let (url, server) = serve_once(
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec(),
    )?;
    assert_eq!(client.http_get(url)?.as_ref(), b"hello");
    server.join().unwrap()?;

    for (status, header, error) in [
        ("200 OK", "Content-Length: 524289", "exceeds 512 KiB"),
        (
            "302 Found",
            "Location: /never-followed",
            "redirects are disabled",
        ),
    ] {
        let (url, server) = serve_once(
            format!("HTTP/1.1 {status}\r\n{header}\r\nConnection: close\r\n\r\n").into_bytes(),
        )?;
        assert!(client
            .http_get(url)
            .unwrap_err()
            .to_string()
            .contains(error));
        server.join().unwrap()?;
    }

    let mut chunked =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n80001\r\n"
            .to_vec();
    chunked.extend(std::iter::repeat_n(b'x', 512 * 1024 + 1));
    chunked.extend_from_slice(b"\r\n0\r\n\r\n");
    let (url, server) = serve_once(chunked)?;
    assert!(client
        .http_get(url)
        .unwrap_err()
        .to_string()
        .contains("exceeds 512 KiB"));
    server.join().unwrap()?;
    Ok(())
}
