use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use prebind::json;
use tokio_tungstenite::tungstenite::Message;

use crate::contract::Gateway;
use crate::database::Destination;
use crate::policy::{Engine, Policy};
use crate::{Adapter, DEADLINE};

mod redis_local;

const TEST_IO: Duration = Duration::from_secs(5);

fn policy(value: prebind::Value) -> Policy {
    Policy::parse(&prebind::serde_json::to_vec(&value).unwrap()).unwrap()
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
        r#"{"databases":{"data":{"engine":"sqlite","url_env":"PREBIND_GATEWAY_DB_TEST","queries":{}}}}"#,
        r#"{"databases":{"data":{"engine":"postgres","url_env":"PASSWORD","queries":{}}}}"#,
    ] {
        assert!(Policy::parse(raw.as_bytes()).is_err());
    }
    assert!(Policy::parse(&vec![b' '; 65537]).is_err());
    let endpoints: BTreeMap<_, _> = (0..17)
        .map(|i| (format!("feed{i}"), "wss://example.org/feed"))
        .collect();
    assert!(Policy::parse(&prebind::serde_json::to_vec(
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
    let secret = format!("PREBIND_GATEWAY_DB_MISSING_{}", std::process::id());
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
    let variable = "PREBIND_GATEWAY_DB_MYSQL_FIXTURE";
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

fn redis_listener() -> io::Result<TcpListener> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn redis_adapter(listener: &TcpListener, max_ttl: u32) -> io::Result<Adapter> {
    Adapter::new(policy(json!({
        "redis": {"data": {"address": listener.local_addr()?.to_string(), "prefix": "scope-A", "max_ttl_seconds": max_ttl}}
    })))
}

const REDIS_GET: &[u8] = b"*2\r\n$3\r\nGET\r\n$12\r\nscope-A:item\r\n";
const REDIS_SET: &[u8] =
    b"*6\r\n$3\r\nSET\r\n$12\r\nscope-A:item\r\n$5\r\n\xc3\xa9\0\r\n\r\n$2\r\nEX\r\n$2\r\n60\r\n$2\r\nNX\r\n";

fn redis_request(listener: &TcpListener, expected: &[u8]) -> io::Result<TcpStream> {
    let mut stream = accept(listener)?;
    let mut bytes = vec![0; expected.len()];
    stream.read_exact(&mut bytes)?;
    assert_eq!(bytes, expected);
    Ok(stream)
}

#[test]
fn redis_policy_rejects_untrusted_targets_and_invalid_requests_before_connect() -> io::Result<()> {
    for address in [
        "localhost:6379",
        "0.0.0.0:6379",
        "127.0.0.2:6379",
        "127.0.0.1:0",
        "[::1]:0",
        "[::1%0]:6379",
        "[::1%1]:6379",
        "[::ffff:127.0.0.1]:6379",
        "[::2]:6379",
        "redis://127.0.0.1:6379",
    ] {
        assert!(
            Policy::parse(&prebind::serde_json::to_vec(&json!({"redis": {
                "data": {"address": address, "prefix": "data"}
            }}))?)
            .is_err(),
            "{address}"
        );
    }
    for prefix in ["", "a:b", "é", "a b", "a\r\nb", &"x".repeat(33)] {
        assert!(
            Policy::parse(&prebind::serde_json::to_vec(&json!({"redis": {
                "data": {"address": "127.0.0.1:6379", "prefix": prefix}
            }}))?)
            .is_err(),
            "{prefix:?}"
        );
    }
    for raw in [
        r#"{"redis":{"data":{"address":"127.0.0.1:6379","prefix":"ok","max_ttl_seconds":86401}}}"#,
        r#"{"redis":{"data":{"address":"127.0.0.1:6379","prefix":"ok","password":"no"}}}"#,
        r#"{"redis":{"X":{"address":"127.0.0.1:6379","prefix":"ok"}}}"#,
        r#"{"redis":{"data":{"address":"127.0.0.1:6379","prefix":"ok"},"data":{"address":"127.0.0.1:6379","prefix":"ok"}}}"#,
    ] {
        assert!(Policy::parse(raw.as_bytes()).is_err());
    }
    let read_only = policy(json!({"redis": {"data": {"address": "[::1]:6379", "prefix": "test"}}}));
    assert_eq!(read_only.redis["data"].max_ttl_seconds, 0);
    let listener = redis_listener()?;
    let mut read_only = redis_adapter(&listener, 0)?;
    let mut api = redis_adapter(&listener, 60)?;
    let mut default = Adapter::new(Policy::default())?;
    assert_eq!(
        default
            .redis_get("data".into(), "item".into())
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        api.redis_get("missing".into(), "item".into())
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    for key in ["", "a:b", "a b", "a\n", "é", &"x".repeat(129)] {
        assert_eq!(
            api.redis_get("data".into(), key.into()).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    for (read_only_ttl, ttl) in [(true, 1), (false, 0), (false, 61)] {
        let client = if read_only_ttl {
            &mut read_only
        } else {
            &mut api
        };
        assert_eq!(
            client
                .redis_put_if_absent("data".into(), "item".into(), Vec::new().into(), ttl)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }
    assert_eq!(
        api.redis_put_if_absent("data".into(), "item".into(), vec![0; 65537].into(), 60)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn redis_uses_only_exact_prefixed_commands_and_preserves_binary_values() -> io::Result<()> {
    let listener = redis_listener()?;
    let mut api = redis_adapter(&listener, 60)?;
    let worker = thread::spawn(move || -> io::Result<()> {
        for (command, response) in [
            (REDIS_GET, &b"$-1\r\n"[..]),
            (REDIS_SET, &b"+OK\r\n"[..]),
            (REDIS_SET, &b"$-1\r\n"[..]),
            (REDIS_GET, &b"$5\r\n\xc3\xa9\0\r\n\r\n"[..]),
            (REDIS_GET, &b"$0\r\n\r\n"[..]),
        ] {
            let mut stream = redis_request(&listener, command)?;
            stream.write_all(response)?;
            assert_eq!(
                stream.read(&mut [0])?,
                0,
                "each call must close its connection"
            );
        }
        let large = [b"$65536\r\n".as_slice(), &vec![0xa1; 65536], b"\r\n"].concat();
        redis_request(&listener, REDIS_GET)?.write_all(&large)?;
        let command = b"*6\r\n$3\r\nSET\r\n$12\r\nscope-A:item\r\n$0\r\n\r\n$2\r\nEX\r\n$1\r\n1\r\n$2\r\nNX\r\n";
        redis_request(&listener, command)?.write_all(b"+OK\r\n")
    });
    assert!(api.redis_get("data".into(), "item".into())?.is_none());
    let mut put = |value: &[u8], ttl| {
        api.redis_put_if_absent("data".into(), "item".into(), value.to_vec().into(), ttl)
    };
    assert!(put("é\0\r\n".as_bytes(), 60)?);
    assert!(!put("é\0\r\n".as_bytes(), 60)?);
    assert_eq!(
        &api.redis_get("data".into(), "item".into())?.unwrap()[..],
        "é\0\r\n".as_bytes()
    );
    assert!(api
        .redis_get("data".into(), "item".into())?
        .unwrap()
        .is_empty());
    assert_eq!(
        &api.redis_get("data".into(), "item".into())?.unwrap()[..],
        &[0xa1; 65536]
    );
    assert!(api.redis_put_if_absent("data".into(), "item".into(), Vec::new().into(), 1)?);
    worker.join().expect("RESP fixture")
}

#[test]
fn redis_never_retries_and_rejects_bad_or_late_replies() -> io::Result<()> {
    let listener = redis_listener()?;
    let observed = listener.try_clone()?;
    let mut api = redis_adapter(&listener, 60)?;
    let replies = [
        &b"-ERR private server text\r\n"[..],
        b"$-2\r\n",
        b"$+1\r\nx\r\n",
        b"$01\r\nx\r\n",
        b"$65537\r\n",
        b"$99999999999999999999999999999999999999\r\n",
        b"$1\nx\r\n",
        b"$1\r\nx\rx",
        b"$4\r\nx",
        b"",
    ];
    let worker = thread::spawn(move || -> io::Result<()> {
        for reply in replies {
            redis_request(&listener, REDIS_GET)?.write_all(reply)?;
        }
        redis_request(&listener, REDIS_SET)?.write_all(b":1\r\n")?;
        let mut stream = redis_request(&listener, REDIS_GET)?;
        stream.write_all(b"$6\r\nx")?;
        assert_eq!(stream.read(&mut [0])?, 0);
        Ok(())
    });
    for _ in replies {
        let error = api.redis_get("data".into(), "item".into()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "invalid Gateway Redis response");
    }
    let error = api
        .redis_put_if_absent(
            "data".into(),
            "item".into(),
            "é\0\r\n".as_bytes().to_vec().into(),
            60,
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let started = std::time::Instant::now();
    let error = api.redis_get("data".into(), "item".into()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() >= DEADLINE && started.elapsed() < TEST_IO);
    worker.join().expect("RESP fixture")?;
    assert_eq!(
        observed.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    Ok(())
}

const SUBSCRIBE: &[u8] = b"*2\r\n$9\r\nSUBSCRIBE\r\n$6\r\nevents\r\n";
const SUBSCRIBE_ACK: &[u8] = b"*3\r\n$9\r\nsubscribe\r\n$6\r\nevents\r\n:1\r\n";
const PUBLISH: &[u8] = b"*3\r\n$7\r\nPUBLISH\r\n$6\r\nevents\r\n$5\r\n\xc3\xa9\0\r\n\r\n";
const MESSAGE: &[u8] = b"*3\r\n$7\r\nmessage\r\n$6\r\nevents\r\n";

fn redis_events_adapter(
    listener: &TcpListener,
    publish: bool,
    subscribe: bool,
) -> io::Result<Adapter> {
    Adapter::new(policy(json!({
        "redis_channels": {"data": {"address": listener.local_addr()?.to_string(), "channel": "events", "publish": publish, "subscribe": subscribe}}
    })))
}

#[test]
fn redis_event_permissions_are_separate_and_fail_before_connect() -> io::Result<()> {
    for entry in [
        json!({"address":"127.0.0.1:6379","channel":"events"}),
        json!({"address":"127.0.0.1:6379","channel":"events","publish":false,"subscribe":false}),
        json!({"address":"127.0.0.1:0","channel":"events","subscribe":true}),
        json!({"address":"127.0.0.2:6379","channel":"events","subscribe":true}),
        json!({"address":"[::1%0]:6379","channel":"events","publish":true}),
        json!({"address":"localhost:6379","channel":"events","publish":true}),
        json!({"address":"127.0.0.1:6379","channel":"*","subscribe":true}),
        json!({"address":"127.0.0.1:6379","channel":"x".repeat(129),"subscribe":true}),
        json!({"address":"127.0.0.1:6379","channel":"events","publish":true,"patterns":[]}),
    ] {
        assert!(Policy::parse(&prebind::serde_json::to_vec(
            &json!({"redis_channels":{"data":entry}})
        )?)
        .is_err());
    }
    let read = policy(json!({"redis_channels": {
        "data":{"address":"[::1]:6379","channel":"a".repeat(128),"subscribe":true}
    }}));
    assert!(!read.redis_channels["data"].publish);
    let listener = redis_listener()?;
    let mut publisher = redis_events_adapter(&listener, true, false)?;
    let mut subscriber = redis_events_adapter(&listener, false, true)?;
    let mut cache = redis_adapter(&listener, 60)?;
    for error in [
        publisher.redis_subscribe("data".into()).unwrap_err(),
        subscriber
            .redis_publish("data".into(), Vec::new().into())
            .unwrap_err(),
        subscriber.redis_subscribe("events".into()).unwrap_err(),
        cache.redis_subscribe("data".into()).unwrap_err(),
        cache
            .redis_publish("data".into(), Vec::new().into())
            .unwrap_err(),
    ] {
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
    assert_eq!(
        publisher
            .redis_publish("data".into(), vec![0; 65537].into())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn redis_publish_uses_exact_channel_and_requires_canonical_recipient_count() -> io::Result<()> {
    let listener = redis_listener()?;
    let observed = listener.try_clone()?;
    let mut api = redis_events_adapter(&listener, true, false)?;
    let replies = [
        &b":0\r\n"[..],
        b":9223372036854775807\r\n",
        b":-1\r\n",
        b":+1\r\n",
        b":01\r\n",
        b":9223372036854775808\r\n",
        b":184467440737095516160\r\n",
        b"+OK\r\n",
        b"",
    ];
    let worker = thread::spawn(move || -> io::Result<()> {
        for reply in replies {
            redis_request(&listener, PUBLISH)?.write_all(reply)?;
        }
        Ok(())
    });
    let mut publish = || api.redis_publish("data".into(), "é\0\r\n".as_bytes().to_vec().into());
    assert_eq!(publish()?, 0);
    assert_eq!(publish()?, i64::MAX as u64);
    for _ in &replies[2..] {
        let error = publish().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "invalid Gateway Redis response");
    }
    worker.join().expect("publish fixture")?;
    assert_eq!(
        observed.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn redis_subscription_preserves_prefetched_messages_and_rejects_foreign_handles() -> io::Result<()>
{
    let listener = redis_listener()?;
    let mut api = redis_events_adapter(&listener, false, true)?;
    let mut foreign = Adapter::new(Policy::default())?;
    let worker = thread::spawn(move || -> io::Result<()> {
        let mut stream = redis_request(&listener, SUBSCRIBE)?;
        let first = [
            SUBSCRIBE_ACK,
            MESSAGE,
            b"$5\r\n\xc3\xa9\0\r\n\r\n",
            MESSAGE,
            b"$2\r\n\0\xff\r\n",
            MESSAGE,
            b"$5\r",
        ]
        .concat();
        stream.write_all(&first)?;
        thread::sleep(Duration::from_millis(40));
        stream.write_all(b"\nabc")?;
        thread::sleep(Duration::from_millis(40));
        stream.write_all(b"de\r\n")?;
        assert_eq!(
            stream.read(&mut [0])?,
            0,
            "unsubscribe must drop the connection"
        );
        Ok(())
    });
    let id = api.redis_subscribe("data".into())?;
    assert_eq!(
        foreign.redis_receive(id).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        foreign.redis_unsubscribe(id).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(&api.redis_receive(id)?[..], "é\0\r\n".as_bytes());
    assert_eq!(&api.redis_receive(id)?[..], &[0, 255]);
    assert_eq!(&api.redis_receive(id)?[..], b"abcde");
    api.redis_unsubscribe(id)?;
    assert_eq!(
        api.redis_receive(id).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    worker.join().expect("subscription fixture")
}

#[test]
fn redis_subscription_rejects_bad_acks_and_revokes_failed_receives() -> io::Result<()> {
    let listener = redis_listener()?;
    let observed = listener.try_clone()?;
    let mut api = redis_events_adapter(&listener, false, true)?;
    let bad_acks = [
        &b"*4\r\n"[..],
        b"*03\r\n",
        b"*3\r\n$7\r\nmessage\r\n$6\r\nevents\r\n:1\r\n",
        b"*3\r\n$9\r\nsubscribe\r\n$6\r\nothers\r\n:1\r\n",
        b"*3\r\n$9\r\nsubscribe\r\n$6\r\nevents\r\n:2\r\n",
        b"*3\r\n$9\r\nsubscribe\r\n$6\r\nevents\r\n:01\r\n",
    ];
    let bad_messages = [
        &b"*2\r\n"[..],
        b"*3\r\n$8\r\npmessage\r\n$6\r\nevents\r\n$1\r\nx\r\n",
        b"*3\r\n$7\r\nmessage\r\n$6\r\nothers\r\n$1\r\nx\r\n",
        b"*3\r\n$7\r\nmessage\r\n$6\r\nevents\r\n$65537\r\n",
        b"*3\r\n$7\r\nmessage\r\n$6\r\nevents\r\n$1\r\nx\rx",
        b"",
    ];
    let worker = thread::spawn(move || -> io::Result<()> {
        for reply in bad_acks {
            redis_request(&listener, SUBSCRIBE)?.write_all(reply)?;
        }
        for reply in bad_messages {
            redis_request(&listener, SUBSCRIBE)?.write_all(&[SUBSCRIBE_ACK, reply].concat())?;
        }
        let mut open = redis_request(&listener, SUBSCRIBE)?;
        open.write_all(b"*3\r\n$9\r\nsubscribe\r\n$6\r\nevents\r\n:")?;
        assert_eq!(open.read(&mut [0])?, 0);
        let mut receive = redis_request(&listener, SUBSCRIBE)?;
        receive.write_all(&[SUBSCRIBE_ACK, MESSAGE, b"$5\r\nx"].concat())?;
        assert_eq!(receive.read(&mut [0])?, 0);
        Ok(())
    });
    for _ in bad_acks {
        let error = api.redis_subscribe("data".into()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
    for _ in bad_messages {
        let id = api.redis_subscribe("data".into())?;
        assert_eq!(
            api.redis_receive(id).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            api.redis_unsubscribe(id).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
    assert_eq!(
        api.redis_subscribe("data".into()).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    let id = api.redis_subscribe("data".into())?;
    assert_eq!(
        api.redis_receive(id).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert_eq!(
        api.redis_receive(id).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    worker.join().expect("subscription error fixture")?;
    assert_eq!(
        observed.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn redis_subscription_checks_eight_slot_budget_before_connecting() -> io::Result<()> {
    let listener = redis_listener()?;
    let observed = listener.try_clone()?;
    let mut api = redis_events_adapter(&listener, false, true)?;
    let (released, reserved) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || -> io::Result<()> {
        let mut streams = Vec::new();
        for _ in 0..8 {
            let mut stream = redis_request(&listener, SUBSCRIBE)?;
            stream.write_all(SUBSCRIBE_ACK)?;
            streams.push(stream);
        }
        reserved
            .recv_timeout(TEST_IO)
            .expect("slot released by test");
        let mut replacement = redis_request(&listener, SUBSCRIBE)?;
        replacement.write_all(SUBSCRIBE_ACK)?;
        for mut stream in streams.into_iter().chain([replacement]) {
            assert_eq!(stream.read(&mut [0])?, 0);
        }
        Ok(())
    });
    let mut ids = (0..8)
        .map(|_| api.redis_subscribe("data".into()))
        .collect::<io::Result<Vec<_>>>()?;
    assert!(api
        .redis_subscribe("data".into())
        .unwrap_err()
        .to_string()
        .contains("storage budget"));
    assert_eq!(
        observed.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    let old = ids.remove(0);
    api.redis_unsubscribe(old)?;
    released.send(()).unwrap();
    let replacement = api.redis_subscribe("data".into())?;
    assert_eq!(replacement.slot, old.slot);
    assert_ne!(replacement.generation, old.generation);
    assert_eq!(
        api.redis_receive(old).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    for id in ids.into_iter().chain([replacement]) {
        api.redis_unsubscribe(id)?;
    }
    worker.join().expect("subscription capacity fixture")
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
