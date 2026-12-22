use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use prebind::Result;
use tungstenite::{client, protocol::WebSocketConfig, Error, Message};

use crate::{bad, bounded};

const MESSAGE: usize = 32 * 1024;
const WIRE: usize = 64 * 1024;

pub fn exchange(endpoint: &str, message: String, timeout_ms: u32) -> Result<String> {
    let address = endpoint_address(endpoint)?;
    bounded(message.len(), MESSAGE)?;
    if !(1..=5000).contains(&timeout_ms) {
        return Err(bad("WebSocket timeout must be in 1..=5000 milliseconds"));
    }
    let timeout = Duration::from_millis(u64::from(timeout_ms));
    let end = Instant::now() + timeout;
    let stream = TcpStream::connect_timeout(&address, timeout)?;
    let stream = Deadline {
        stream,
        end,
        read: WIRE,
        write: WIRE,
    };
    let config = WebSocketConfig::default()
        .read_buffer_size(8192)
        .write_buffer_size(0)
        .max_write_buffer_size(MESSAGE + 1024)
        .max_message_size(Some(MESSAGE))
        .max_frame_size(Some(MESSAGE));
    let (mut socket, _) = client::client_with_config(endpoint, stream, Some(config)).map_err(
        |error| match error {
            tungstenite::HandshakeError::Failure(error) => ws_error(error),
            _ => io::Error::new(
                io::ErrorKind::TimedOut,
                "loopback WebSocket handshake was interrupted",
            ),
        },
    )?;
    socket
        .send(Message::Text(message.into()))
        .map_err(ws_error)?;
    for _ in 0..16 {
        match socket.read().map_err(ws_error)? {
            Message::Text(reply) => {
                let _ = socket.close(None);
                return Ok(reply.to_string());
            }
            Message::Ping(_) | Message::Pong(_) => socket.flush().map_err(ws_error)?,
            _ => return Err(bad("expected a WebSocket text reply")),
        }
    }
    Err(bad("WebSocket control message budget exceeded"))
}

fn endpoint_address(endpoint: &str) -> Result<SocketAddr> {
    bounded(endpoint.len(), 64)?;
    let authority = endpoint
        .strip_prefix("ws://")
        .and_then(|rest| rest.strip_suffix('/'))
        .ok_or_else(|| bad("expected ws://127.0.0.1:PORT/ or ws://[::1]:PORT/"))?;
    let address: SocketAddr = authority
        .parse()
        .map_err(|_| bad("expected a literal loopback IP and port"))?;
    if address.port() == 0
        || !matches!(
            address.ip(),
            IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V6(Ipv6Addr::LOCALHOST)
        )
        || authority != address.to_string()
    {
        return Err(bad(
            "WebSocket requires the canonical numeric loopback endpoint",
        ));
    }
    Ok(address)
}

fn ws_error(error: Error) -> io::Error {
    match error {
        Error::Io(error) if error.kind() == io::ErrorKind::WouldBlock => io::Error::new(
            io::ErrorKind::TimedOut,
            "loopback WebSocket deadline expired",
        ),
        Error::Io(error) => error,
        _ => io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid loopback WebSocket handshake or message",
        ),
    }
}

struct Deadline {
    stream: TcpStream,
    end: Instant,
    read: usize,
    write: usize,
}

impl Deadline {
    fn remaining(&self) -> Result<Duration> {
        let remaining = self.end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "loopback WebSocket deadline expired",
            ));
        }
        Ok(remaining)
    }
}

impl Read for Deadline {
    fn read(&mut self, bytes: &mut [u8]) -> Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.read == 0 {
            return Err(bad("WebSocket read budget exceeded"));
        }
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        let len = bytes.len().min(self.read);
        let read = self.stream.read(&mut bytes[..len])?;
        self.read -= read;
        Ok(read)
    }
}

impl Write for Deadline {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        bounded(bytes.len(), self.write)?;
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        let written = self.stream.write(bytes)?;
        self.write -= written;
        Ok(written)
    }

    fn flush(&mut self) -> Result<()> {
        self.remaining()?;
        self.stream.flush()
    }
}
