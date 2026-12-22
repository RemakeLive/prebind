use std::collections::BTreeMap;

use futures_util::{SinkExt, StreamExt};
use prebind::{Bytes, Result};
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, IF_NONE_MATCH,
};
use reqwest::{Client, Method, Url};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::{denied, failed, invalid, HttpReply};

const MAX_BODY: usize = 256 * 1024;
const MAX_MESSAGE: usize = 64 * 1024;
pub(crate) const SOCKET_BUDGET: usize = 256 * 1024;
pub(crate) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(crate) async fn request(
    client: &Client,
    url: &Url,
    method: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
) -> Result<HttpReply> {
    if body.len() > MAX_BODY {
        return Err(invalid("Gateway HTTP body exceeds 256 KiB"));
    }
    let method = Method::from_bytes(method.as_bytes()).map_err(|_| denied())?;
    let mut response = client
        .request(method, url.clone())
        .headers(request_headers(headers)?)
        .body(body)
        .send()
        .await
        .map_err(|_| failed("HTTP request"))?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_BODY as u64)
    {
        return Err(invalid("Gateway HTTP body exceeds 256 KiB"));
    }
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .map(|value| {
            value
                .to_str()
                .ok()
                .filter(|s| s.len() <= 1024 && s.bytes().all(|b| (b' '..=b'~').contains(&b)))
                .map(str::to_owned)
                .ok_or_else(|| invalid("invalid Gateway response content type"))
        })
        .transpose()?;
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| failed("HTTP response"))?
    {
        if chunk.len() > MAX_BODY - body.len() {
            return Err(invalid("Gateway HTTP body exceeds 256 KiB"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(HttpReply {
        status,
        content_type,
        body: Bytes(body),
    })
}

fn request_headers(headers: BTreeMap<String, String>) -> Result<HeaderMap> {
    let mut output = HeaderMap::new();
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| denied())?;
        if ![ACCEPT, CONTENT_TYPE, IF_NONE_MATCH, AUTHORIZATION].contains(&name) {
            return Err(denied());
        }
        if value.len() > 4096
            || !value.bytes().all(|b| (b' '..=b'~').contains(&b))
            || output.contains_key(&name)
        {
            return Err(invalid("invalid or duplicate Gateway header"));
        }
        let mut value =
            HeaderValue::from_str(&value).map_err(|_| invalid("invalid Gateway header"))?;
        value.set_sensitive(name == AUTHORIZATION);
        output.insert(name, value);
    }
    Ok(output)
}

pub(crate) async fn open(url: &Url) -> Result<Socket> {
    let config = WebSocketConfig::default()
        .read_buffer_size(8 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE + 1024)
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    tokio_tungstenite::connect_async_with_config(url.as_str(), Some(config), true)
        .await
        .map(|(socket, _)| socket)
        .map_err(|_| failed("WebSocket handshake"))
}

pub(crate) async fn send(socket: &mut Socket, text: String) -> Result<()> {
    if text.len() > MAX_MESSAGE {
        return Err(invalid("Gateway WebSocket message exceeds 64 KiB"));
    }
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|_| failed("WebSocket send"))
}

pub(crate) async fn receive(socket: &mut Socket) -> Result<String> {
    for _ in 0..128 {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => return Ok(text.to_string()),
            Some(Ok(Message::Ping(_))) => {
                socket.flush().await.map_err(|_| failed("WebSocket pong"))?
            }
            Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Close(_))) => {
                socket
                    .flush()
                    .await
                    .map_err(|_| failed("WebSocket close"))?;
                break;
            }
            _ => break,
        }
    }
    Err(failed("WebSocket receive"))
}

pub(crate) async fn close(socket: &mut Socket) -> Result<()> {
    SinkExt::close(socket)
        .await
        .map_err(|_| failed("WebSocket close"))
}
