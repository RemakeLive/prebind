use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

use prebind::{Bytes, Result};

use crate::{backend::Studio, pipeline::Metadata};

pub fn fetch(studio: &mut Studio, metadata: &Metadata) -> Result<Bytes> {
    fetch_details(studio, metadata).map(|(_, reply)| reply)
}

pub fn fetch_details(studio: &mut Studio, metadata: &Metadata) -> Result<(String, Bytes)> {
    let body = prebind::serde_json::to_vec(metadata)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let url = format!("http://{}/studio-metadata", listener.local_addr()?);
    let server = thread::Builder::new()
        .name("studio-loopback".into())
        .spawn(move || respond(listener, &body))?;
    let reply = studio.http_get(url.clone());
    let served = server
        .join()
        .map_err(|_| io::Error::other("metadata fixture panicked"))?;
    let reply = reply?;
    served?;
    if reply.len() > 4096 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "metadata exceeds 4 KiB",
        ));
    }
    Ok((url, reply))
}

fn respond(listener: TcpListener, body: &[u8]) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let (mut stream, _) = loop {
        match listener.accept() {
            Ok(client) => break client,
            Err(err) if err.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(2))
            }
            Err(err) => return Err(err),
        }
    };
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut request = std::io::Read::take(BufReader::new(&mut stream), 4096);
    let mut line = String::new();
    request.read_line(&mut line)?;
    if line != "GET /studio-metadata HTTP/1.1\r\n" {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "unexpected metadata request",
        ));
    }
    loop {
        line.clear();
        if request.read_line(&mut line)? == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        if line == "\r\n" {
            break;
        }
    }
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
    stream.write_all(body)
}
