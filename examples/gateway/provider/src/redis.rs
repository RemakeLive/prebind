use std::io::{self, ErrorKind};
use std::net::SocketAddr;

use prebind::{Bytes, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::policy::{cache_token, RedisCache, RedisChannel};
use crate::{denied, failed, invalid};

const MAX_VALUE: usize = 64 * 1024;
const MAX_HEADER: usize = 32;
pub(crate) const SUBSCRIPTION_BUDGET: usize = prebind_resources::MAX_RETAINED_BYTES / 8;

type Stream = BufReader<TcpStream>;

pub(crate) struct Subscription {
    stream: Stream,
    channel: String,
}

impl Subscription {
    pub(crate) async fn open(config: &RedisChannel) -> Result<Self> {
        let mut stream =
            request(config.address, &[b"SUBSCRIBE", config.channel.as_bytes()]).await?;
        event_prefix(&mut stream, b"subscribe", &config.channel).await?;
        expect_header(&mut stream, b":1").await?;
        Ok(Self {
            stream,
            channel: config.channel.clone(),
        })
    }

    pub(crate) async fn receive(&mut self) -> Result<Bytes> {
        event_prefix(&mut self.stream, b"message", &self.channel).await?;
        let mut header = [0; MAX_HEADER];
        let len = bulk_length(read_header(&mut self.stream, &mut header).await?)?;
        read_bulk(&mut self.stream, len).await
    }
}

pub(crate) async fn publish(config: &RedisChannel, value: &Bytes) -> Result<u64> {
    check_value(value)?;
    let mut stream = request(
        config.address,
        &[b"PUBLISH", config.channel.as_bytes(), value],
    )
    .await?;
    let mut header = [0; MAX_HEADER];
    decimal(
        read_header(&mut stream, &mut header).await?,
        b":",
        i64::MAX as u64,
    )
}

async fn event_prefix(stream: &mut Stream, kind: &[u8], channel: &str) -> Result<()> {
    expect_header(stream, b"*3").await?;
    expect_bulk(stream, kind).await?;
    expect_bulk(stream, channel.as_bytes()).await
}

async fn expect_header(stream: &mut Stream, expected: &[u8]) -> Result<()> {
    let mut header = [0; MAX_HEADER];
    if read_header(stream, &mut header).await? != expected {
        return Err(response_error());
    }
    Ok(())
}

async fn expect_bulk(stream: &mut Stream, expected: &[u8]) -> Result<()> {
    let mut header = [0; MAX_HEADER];
    let len = bulk_length(read_header(stream, &mut header).await?)?;
    if len != expected.len() || &read_bulk(stream, len).await?[..] != expected {
        return Err(response_error());
    }
    Ok(())
}

pub(crate) async fn get(config: &RedisCache, key: &str) -> Result<Option<Bytes>> {
    let key = scoped_key(config, key)?;
    let mut stream = request(config.address, &[b"GET", key.as_bytes()]).await?;
    let mut header = [0; MAX_HEADER];
    let header = read_header(&mut stream, &mut header).await?;
    if header == b"$-1" {
        return Ok(None);
    }
    read_bulk(&mut stream, bulk_length(header)?).await.map(Some)
}

async fn read_bulk(stream: &mut Stream, len: usize) -> Result<Bytes> {
    let mut bytes = vec![0; len];
    let mut terminator = [0; 2];
    stream
        .read_exact(&mut bytes)
        .await
        .map_err(|_| response_error())?;
    stream
        .read_exact(&mut terminator)
        .await
        .map_err(|_| response_error())?;
    if terminator != *b"\r\n" {
        return Err(response_error());
    }
    Ok(bytes.into())
}

pub(crate) async fn put_if_absent(
    config: &RedisCache,
    key: &str,
    value: &Bytes,
    ttl_seconds: u32,
) -> Result<bool> {
    let key = scoped_key(config, key)?;
    check_value(value)?;
    if !(1..=config.max_ttl_seconds).contains(&ttl_seconds) {
        return Err(denied());
    }
    let seconds = ttl_seconds.to_string();
    let mut stream = request(
        config.address,
        &[
            b"SET",
            key.as_bytes(),
            value,
            b"EX",
            seconds.as_bytes(),
            b"NX",
        ],
    )
    .await?;
    let mut header = [0; MAX_HEADER];
    match read_header(&mut stream, &mut header).await? {
        b"+OK" => Ok(true),
        b"$-1" => Ok(false),
        _ => Err(response_error()),
    }
}

fn check_value(value: &Bytes) -> Result<()> {
    if value.len() > MAX_VALUE {
        return Err(invalid("Gateway Redis value exceeds 64 KiB"));
    }
    Ok(())
}

fn scoped_key(config: &RedisCache, key: &str) -> Result<String> {
    if !cache_token(key, 128) {
        return Err(invalid("invalid Gateway Redis key"));
    }
    Ok(format!("{}:{key}", config.prefix))
}

async fn request(address: SocketAddr, parts: &[&[u8]]) -> Result<Stream> {
    let mut request = format!("*{}\r\n", parts.len()).into_bytes();
    for part in parts {
        request.extend_from_slice(format!("${}\r\n", part.len()).as_bytes());
        request.extend_from_slice(part);
        request.extend_from_slice(b"\r\n");
    }
    let mut stream = TcpStream::connect(address)
        .await
        .map_err(|_| failed("Redis connection"))?;
    stream
        .write_all(&request)
        .await
        .map_err(|_| failed("Redis request"))?;
    Ok(BufReader::new(stream))
}

async fn read_header<'a>(
    stream: &mut Stream,
    header: &'a mut [u8; MAX_HEADER],
) -> Result<&'a [u8]> {
    for index in 0..MAX_HEADER - 1 {
        match stream.read_u8().await.map_err(|_| response_error())? {
            b'\r' => {
                if stream.read_u8().await.map_err(|_| response_error())? == b'\n' {
                    return Ok(&header[..index]);
                }
                return Err(response_error());
            }
            b'\n' => return Err(response_error()),
            byte => header[index] = byte,
        }
    }
    Err(response_error())
}

fn bulk_length(header: &[u8]) -> Result<usize> {
    decimal(header, b"$", MAX_VALUE as u64).map(|size| size as usize)
}

fn decimal(header: &[u8], prefix: &[u8], maximum: u64) -> Result<u64> {
    let digits = header.strip_prefix(prefix).ok_or_else(response_error)?;
    if digits.is_empty()
        || (digits.len() > 1 && digits[0] == b'0')
        || !digits.iter().all(u8::is_ascii_digit)
    {
        return Err(response_error());
    }
    let mut size = 0u64;
    for digit in digits {
        size = size
            .checked_mul(10)
            .and_then(|size| size.checked_add(u64::from(digit - b'0')))
            .filter(|&size| size <= maximum)
            .ok_or_else(response_error)?;
    }
    Ok(size)
}

fn response_error() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid Gateway Redis response")
}
