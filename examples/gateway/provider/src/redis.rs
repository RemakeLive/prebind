use std::io::{self, ErrorKind};
use std::net::SocketAddr;

use link::{Bytes, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::policy::{cache_token, RedisCache};
use crate::{denied, failed, invalid};

const MAX_VALUE: usize = 64 * 1024;
const MAX_HEADER: usize = 32;

pub(crate) async fn get(config: &RedisCache, key: &str) -> Result<Option<Bytes>> {
    let key = scoped_key(config, key)?;
    let mut stream = request(config.address, &[b"GET", key.as_bytes()]).await?;
    let mut header = [0; MAX_HEADER];
    let header = read_header(&mut stream, &mut header).await?;
    if header == b"$-1" {
        return Ok(None);
    }
    let len = bulk_length(header)?;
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
    Ok(Some(bytes.into()))
}

pub(crate) async fn put_if_absent(
    config: &RedisCache,
    key: &str,
    value: &Bytes,
    ttl_seconds: u32,
) -> Result<bool> {
    let key = scoped_key(config, key)?;
    if value.len() > MAX_VALUE {
        return Err(invalid("Gateway Redis value exceeds 64 KiB"));
    }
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

fn scoped_key(config: &RedisCache, key: &str) -> Result<String> {
    if !cache_token(key, 128) {
        return Err(invalid("invalid Gateway Redis key"));
    }
    Ok(format!("{}:{key}", config.prefix))
}

async fn request(address: SocketAddr, parts: &[&[u8]]) -> Result<BufReader<TcpStream>> {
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
    stream: &mut BufReader<TcpStream>,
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
    let digits = header.strip_prefix(b"$").ok_or_else(response_error)?;
    if digits.is_empty()
        || (digits.len() > 1 && digits[0] == b'0')
        || !digits.iter().all(u8::is_ascii_digit)
    {
        return Err(response_error());
    }
    let mut size = 0usize;
    for digit in digits {
        size = size * 10 + usize::from(digit - b'0');
        if size > MAX_VALUE {
            return Err(response_error());
        }
    }
    Ok(size)
}

fn response_error() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid Gateway Redis response")
}
