use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use link::json;
use tokio_tungstenite::tungstenite::Message;

use crate::contract::Gateway;
use crate::database::Destination;
use crate::policy::{Engine, Policy};
use crate::{Adapter, DEADLINE};

const TEST_IO: Duration = Duration::from_secs(5);

fn policy(value: link::Value) -> Policy {
    Policy::parse(&link::serde_json::to_vec(&value).unwrap()).unwrap()
}

#[test]
fn policy_is_deny_by_default_and_refuses_untrusted_shapes() -> io::Result<()> {
    let mut api = Adapter::new(Policy::default())?;
    assert!(api
        .http_request(
            "missing".into(),
            "GET".into(),
            BTreeMap::new(),
            Vec::new().into()
        )
        .is_err());
    assert!(api.ws_open("missing".into()).is_err());
    assert!(api
        .db_query("missing".into(), "lookup".into(), "secret".into())
        .is_err());
    for raw in [
        r#"{"unexpected":{}}"#,
        r#"{"http":{"BAD":{"url":"https://example.org/a","methods":["GET"]}}}"#,
        r#"{"http":{"api":{"url":"http://localhost/","methods":["GET"]}}}"#,
        r#"{"http":{"api":{"url":"http://example.org/","methods":["GET"]}}}"#,
        r#"{"http":{"api":{"url":"https://user:secret@example.org/","methods":["GET"]}}}"#,
        r#"{"http":{"api":{"url":"https://@example.org/","methods":["GET"]}}}"#,
        r#"{"http":{"api":{"url":"https://example.org/#x","methods":["GET"]}}}"#,
        r#"{"http":{"api":{"url":"https://example.org/","methods":["GET","GET"]}}}"#,
        r#"{"http":{"api":{"url":"https://example.org/","methods":["TRACE"]}}}"#,
        r#"{"websockets":{"api":"ws://localhost/a"}}"#,
        r#"{"websockets":{"api":"wss://example.org/feed","api":"ws://127.0.0.1/feed"}}"#,
        r#"{"databases":{"data":{"engine":"sqlite","url_env":"LINK_GATEWAY_DB_TEST","queries":{}}}}"#,
        r#"{"databases":{"data":{"engine":"postgres","url_env":"PASSWORD","queries":{}}}}"#,
    ] {
        assert!(Policy::parse(raw.as_bytes()).is_err());
    }
    assert!(Policy::parse(&vec![b' '; 65537]).is_err());
    let endpoints: BTreeMap<_, _> = (0..17)
        .map(|i| (format!("feed{i}"), "wss://example.org/feed"))
        .collect();
    assert!(Policy::parse(&link::serde_json::to_vec(
        &json!({"websockets": endpoints})
    )?)
    .is_err());
    assert!(Policy::read(std::path::Path::new("relative.json")).is_err());
    Ok(())
}

#[test]
fn database_uri_modes_and_missing_secret_are_fail_closed() -> io::Result<()> {
    for (engine, url) in [
        (Engine::Postgres, "postgres://user@localhost/data"),
        (
            Engine::Postgres,
            "postgres://user@example.org/data?sslmode=verify-full",
        ),
        (
            Engine::Mysql,
            "mysql://user@example.org/data?ssl-mode=verify_identity",
        ),
        (
            Engine::Mysql,
            "mysql://user@[::1]/data?ssl-mode=verify_identity",
        ),
    ] {
        assert!(!Destination::parse(engine, url)?.plaintext);
    }
    assert!(Destination::parse(Engine::Postgres, "postgres://user@127.0.0.1/data")?.plaintext);
    assert!(Destination::parse(Engine::Mysql, "mysql://user@[::1]/data")?.plaintext);
    for (engine, url) in [
        (
            Engine::Postgres,
            "postgres://user@example.org/data?sslmode=disable",
        ),
        (
            Engine::Mysql,
            "mysql://user@localhost/data?ssl-mode=disabled",
        ),
        (
            Engine::Postgres,
            "postgres://user@127.0.0.1/data?host=example.org",
        ),
        (
            Engine::Mysql,
            "mysql://user@127.0.0.1/data?socket=/some/file",
        ),
        (Engine::Postgres, "postgres://user@%2Ftmp/data"),
        (Engine::Postgres, "postgres://user:secret@127.0.0.1/"),
    ] {
        assert!(Destination::parse(engine, url).is_err());
    }
    let secret = format!("LINK_GATEWAY_DB_MISSING_{}", std::process::id());
    assert!(std::env::var_os(&secret).is_none());
    for engine in ["postgres", "mysql"] {
        let mut api = Adapter::new(policy(json!({
            "databases": {"data":{"engine":engine,"url_env":secret,"queries":{"lookup":"select $1"}}}
        })))?;
        assert_eq!(
            api.db_query("data".into(), "unknown".into(), "synthetic".into())
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            api.db_query("data".into(), "lookup".into(), "synthetic".into())
                .unwrap_err()
                .to_string(),
            "Gateway database secret is unavailable"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires the disposable loopback MySQL 8.4 fixture (bun tooling/test-mysql.ts)"]
fn mysql_loopback_named_queries() -> io::Result<()> {
    let variable = "LINK_GATEWAY_DB_MYSQL_FIXTURE";
    let uri = std::env::var(variable).map_err(|_| io::Error::other("missing MySQL fixture URI"))?;
    let endpoint = uri
        .strip_prefix("mysql://fixture:")
        .and_then(|uri| uri.strip_suffix("/linkfixture"))
        .and_then(|uri| uri.split_once("@127.0.0.1:"));
    assert!(
        endpoint.is_some_and(|(password, port)| {
            password.len() == 64
                && password.bytes().all(|byte| byte.is_ascii_hexdigit())
                && port.bytes().all(|byte| byte.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port > 0)
        }),
        "expected a loopback MySQL fixture URI"
    );

    let mut api = Adapter::new(policy(json!({
        "databases": {"data":{
            "engine":"mysql",
            "url_env":variable,
            "queries":{
                "lookup":"SELECT CAST(? AS CHAR CHARACTER SET utf8mb4)",
                "wide":"SELECT CAST(? AS CHAR), 'other'",
                "many":"WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<129) SELECT CAST(? AS CHAR) FROM seq"
            }
        }}
    })))?;
    let mut query =
        |name: &str, input: &str| api.db_query("data".into(), name.into(), input.into());
    for input in [
        "O'Reilly said \"hello\"",
        "café 東京 🦀",
        "second distinct value",
    ] {
        assert_eq!(query("lookup", input)?, [input]);
    }
    assert_eq!(
        query("unknown", "fixture").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        query("wide", "fixture").unwrap_err().to_string(),
        "Gateway query requires one parameter and one text column"
    );
    assert_eq!(
        query("many", "fixture").unwrap_err().to_string(),
        "Gateway database result exceeds 128 rows or 128 KiB"
    );
    assert_eq!(query("lookup", "still usable")?, ["still usable"]);
    Ok(())
}

fn accept(listener: &TcpListener) -> io::Result<TcpStream> {
    let end = std::time::Instant::now() + TEST_IO;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_read_timeout(Some(TEST_IO))?;
                stream.set_write_timeout(Some(TEST_IO))?;
                return Ok(stream);
            }
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock && std::time::Instant::now() < end =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    }
}

fn http_server(
    reply: impl FnOnce(&mut TcpStream) -> io::Result<()> + Send + 'static,
) -> io::Result<(String, thread::JoinHandle<io::Result<Vec<String>>>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let url = format!("http://{}/exact?mode=1", listener.local_addr()?);
    let worker = thread::spawn(move || {
        let mut stream = accept(&listener)?;
        let mut request = BufReader::new(&mut stream);
        let mut lines = Vec::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            request.read_line(&mut line)?;
            if line.is_empty() || line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            lines.push(line);
        }
        if length != 0 {
            let mut body = vec![0; length];
            request.read_exact(&mut body)?;
            lines.push(String::from_utf8(body).unwrap());
        }
        reply(&mut stream)?;
        Ok(lines)
    });
    Ok((url, worker))
}

#[test]
fn http_only_uses_selected_url_and_methods_and_does_not_follow_redirects() -> io::Result<()> {
    let forbidden = TcpListener::bind(("127.0.0.1", 0))?;
    forbidden.set_nonblocking(true)?;
    let other = forbidden.local_addr()?;
    let (url, server) = http_server(move |socket| {
        write!(socket, "HTTP/1.1 302 Found\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nLocation: http://{other}/redirect\r\nConnection: close\r\n\r\nok")
    })?;
    let mut api = Adapter::new(policy(
        json!({"http":{"api":{"url":url,"methods":["POST"]}}}),
    ))?;
    let request = |api: &mut Adapter, route: &str, method: &str, headers, body: Vec<u8>| {
        api.http_request(route.into(), method.into(), headers, body.into())
    };
    assert!(request(&mut api, &url, "POST", BTreeMap::new(), vec![]).is_err());
    assert!(request(&mut api, "api", "GET", BTreeMap::new(), vec![]).is_err());
    for headers in [
        [("Host".to_owned(), "localhost".to_owned())].into(),
        [(
            "Authorization".to_owned(),
            "secret\r\nX-Test: no".to_owned(),
        )]
        .into(),
        [
            ("Accept".to_owned(), "*/*".to_owned()),
            ("accept".to_owned(), "*/*".to_owned()),
        ]
        .into(),
    ] {
        assert!(request(&mut api, "api", "POST", headers, vec![]).is_err());
    }
    assert!(request(&mut api, "api", "POST", BTreeMap::new(), vec![0; 262145]).is_err());
    let headers = [
        ("accept".to_owned(), "text/plain".to_owned()),
        ("Authorization".to_owned(), "Bearer synthetic".to_owned()),
    ]
    .into();
    let reply = request(&mut api, "api", "POST", headers, b"request".to_vec())?;
    assert_eq!(reply.status, 302);
    assert_eq!(reply.content_type.as_deref(), Some("text/plain"));
    assert_eq!(&reply.body.0, b"ok");
    let request = server.join().unwrap()?;
    assert_eq!(request[0], "POST /exact?mode=1 HTTP/1.1\r\n");
    assert!(request
        .iter()
        .any(|line| line.eq_ignore_ascii_case("authorization: bearer synthetic\r\n")));
    assert_eq!(request.last().unwrap(), "request");
    assert_eq!(
        forbidden.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn http_caps_streamed_response_without_a_length() -> io::Result<()> {
    let (url, server) = http_server(|socket| {
        socket.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n40001\r\n",
        )?;
        let _ = socket.write_all(&vec![b'x'; 262145]);
        let _ = socket.write_all(b"\r\n0\r\n\r\n");
        Ok(())
    })?;
    let mut api = Adapter::new(policy(
        json!({"http":{"api":{"url":url,"methods":["GET"]}}}),
    ))?;
    let result = api.http_request(
        "api".into(),
        "GET".into(),
        BTreeMap::new(),
        Vec::new().into(),
    );
    server.join().unwrap()?;
    assert_eq!(
        result.unwrap_err().to_string(),
        "Gateway HTTP body exceeds 256 KiB"
    );
    Ok(())
}

fn websocket_server(
    behavior: impl AsyncFnOnce(tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>)
        + Send
        + 'static,
) -> io::Result<(String, thread::JoinHandle<()>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let url = format!("ws://{}/stream", listener.local_addr()?);
    let server = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(TEST_IO, async {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    let (stream, _) = listener.accept().await.unwrap();
                    let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    behavior(socket).await;
                })
                .await
                .unwrap();
            });
    });
    Ok((url, server))
}

#[test]
fn websocket_is_persistent_and_closed_handles_stay_stale() -> io::Result<()> {
    let (url, server) = websocket_server(async |mut socket| {
        for expected in ["first", "second"] {
            let text = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(text, expected);
            socket
                .send(Message::Ping(b"probe".as_slice().into()))
                .await
                .unwrap();
            socket.send(Message::Text(text)).await.unwrap();
            assert_eq!(
                socket.next().await.unwrap().unwrap(),
                Message::Pong(b"probe".as_slice().into())
            );
        }
        assert!(matches!(
            socket.next().await.unwrap().unwrap(),
            Message::Close(_)
        ));
    })?;
    let mut api = Adapter::new(policy(json!({"websockets":{"feed":url}})))?;
    let id = api.ws_open("feed".into())?;
    for text in ["first", "second"] {
        api.ws_send(id, text.into())?;
        assert_eq!(api.ws_receive(id)?, text);
    }
    api.ws_close(id)?;
    assert!(api.ws_receive(id).is_err());
    assert!(api.ws_close(id).is_err());
    server.join().unwrap();
    Ok(())
}

#[test]
fn websocket_decoder_and_deadline_invalidate_socket() -> io::Result<()> {
    for oversized in [true, false] {
        let (url, server) = websocket_server(async move |mut socket| {
            if oversized {
                let _ = socket.send(Message::Text("x".repeat(65537).into())).await;
            } else {
                tokio::time::sleep(DEADLINE + Duration::from_millis(150)).await;
            }
        })?;
        let mut api = Adapter::new(policy(json!({"websockets":{"feed":url}})))?;
        let id = api.ws_open("feed".into())?;
        let error = api.ws_receive(id).unwrap_err();
        if !oversized {
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        }
        assert!(api.ws_send(id, "stale".into()).is_err());
        assert!(api.ws_close(id).is_err());
        server.join().unwrap();
    }
    Ok(())
}
