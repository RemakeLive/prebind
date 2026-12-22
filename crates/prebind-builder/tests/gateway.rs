#![forbid(unsafe_code)]

mod common;
use common::consumer_target;

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

fn accept(listener: &TcpListener, end: Instant) -> io::Result<TcpStream> {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                return Ok(stream);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < end => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    }
}

#[test]
fn prepared_gateway_is_policy_gated_in_a_micro_project() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("gateway-client");
    let policy = root.join("gateway policy.json");
    let command = |args: &[&str], configured: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_prebind-builder"));
        cmd.current_dir(if args[0] == "new" { &root } else { &app })
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", consumer_target())
            .env_remove("PREBIND_GATEWAY_POLICY")
            .args(args);
        if configured {
            cmd.env("PREBIND_GATEWAY_POLICY", &policy);
        }
        cmd
    };
    let cli = |args: &[&str], configured: bool| {
        let result = command(args, configured).output()?;
        assert!(
            result.status.success(),
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        Ok::<_, io::Error>(String::from_utf8(result.stdout).unwrap())
    };
    cli(&["new", "gateway-client", "--profile", "micro"], false)?;
    assert!(cli(&["prepare", "gateway"], false)?.contains("provider=gateway"));
    cli(&["add", "gateway"], false)?;
    cli(&["install"], false)?;
    assert!(cli(&["check"], false)?.contains("installation=verified"));
    let info = cli(&["info", "gateway"], false)?;
    assert!(info.contains("package_version=1.2.0"));
    assert!(info.contains("method=redis_get"));
    assert!(info.contains("method=redis_put_if_absent"));
    assert!(info.contains("method=redis_publish"));
    for method in [
        "gateway.ws_open",
        "gateway.ws_send",
        "gateway.ws_receive",
        "gateway.ws_close",
        "gateway.redis_subscribe",
        "gateway.redis_receive",
        "gateway.redis_unsubscribe",
    ] {
        let output = command(&["pipeline", "check", method], false).output()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && output.stdout.is_empty(),
            "{method}: {stderr}"
        );
        assert!(
            stderr.contains("pipeline does not support resource methods"),
            "{method}: {stderr}"
        );
    }
    let generated = command(&["pipeline", "generate", "gateway.redis_receive"], false).output()?;
    assert!(!generated.status.success() && generated.stdout.is_empty());
    assert!(String::from_utf8_lossy(&generated.stderr)
        .contains("pipeline does not support resource methods"));
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.prebind/modules.rs");
fn main() -> prebind::Result<()> {
    gateway::with(|api| {
        assert!(api.http_request("http://127.0.0.1/".into(), "GET".into(), Default::default(), Vec::new().into()).is_err());
        let error = gateway::WebSocket::open(api, "missing".into()).err()
            .expect("unconfigured WebSocket endpoint should fail");
        assert!(error.to_string().contains("denied by policy"));
        assert!(api.db_query("missing".into(), "lookup".into(), "synthetic".into()).is_err());
        let reply = api.http_request("widgets".into(), "GET".into(), Default::default(), Vec::new().into());
        let cached = api.redis_get("artifacts".into(), "item".into());
        let value = "é\0\r\n".as_bytes();
        if std::env::var_os("PREBIND_GATEWAY_POLICY").is_some() {
            let reply = reply?;
            assert_eq!(reply.status, 200);
            assert_eq!(reply.content_type.as_deref(), Some("text/plain"));
            assert_eq!(&reply.body[..], b"micro");
            assert!(cached?.is_none());
            assert!(api.redis_put_if_absent("artifacts".into(), "item".into(), value.to_vec().into(), 60)?);
            assert!(!api.redis_put_if_absent("artifacts".into(), "item".into(), b"other".to_vec().into(), 60)?);
            assert_eq!(&api.redis_get("artifacts".into(), "item".into())?.unwrap()[..], value);
            assert!(api.redis_subscribe("sender".into()).unwrap_err().to_string().contains("denied by policy"));
            assert!(api.redis_publish("listener".into(), value.to_vec().into()).unwrap_err().to_string().contains("denied by policy"));
            let mut sub = gateway::RedisSubscription::open(api, "listener".into())?;
            assert_eq!(&sub.receive()?[..], value);
            sub.close()?;
            drop(gateway::RedisSubscription::open(api, "listener".into())?);
            assert_eq!(api.redis_publish("sender".into(), value.to_vec().into())?, 2);
            println!("Gateway Micro loopback passed");
        } else {
            assert!(reply.unwrap_err().to_string().contains("denied by policy"));
            assert!(cached.unwrap_err().to_string().contains("denied by policy"));
            let error = api.redis_put_if_absent("artifacts".into(), "item".into(), value.to_vec().into(), 60).unwrap_err();
            assert!(error.to_string().contains("denied by policy"));
            let error = gateway::RedisSubscription::open(api, "listener".into()).err().expect("unconfigured subscription should fail");
            assert!(error.to_string().contains("denied by policy"));
            assert!(api.redis_publish("sender".into(), value.to_vec().into()).unwrap_err().to_string().contains("denied by policy"));
            println!("Gateway Micro default deny passed");
        }
        Ok(())
    })
}
"#,
    )?;
    assert!(cli(&["run"], false)?.contains("Gateway Micro default deny passed"));

    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let redis = TcpListener::bind(("127.0.0.1", 0))?;
    redis.set_nonblocking(true)?;
    let publisher = TcpListener::bind(("127.0.0.1", 0))?;
    publisher.set_nonblocking(true)?;
    let subscriber = TcpListener::bind(("127.0.0.1", 0))?;
    subscriber.set_nonblocking(true)?;
    fs::write(
        &policy,
        prebind::serde_json::to_vec(&prebind::json!({
            "http":{"widgets":{"url":format!("http://{}/widgets?exact=1", listener.local_addr()?),"methods":["GET"]}},
            "redis":{"artifacts":{"address":redis.local_addr()?.to_string(),"prefix":"desk","max_ttl_seconds":60}},
            "redis_channels":{
                "sender":{"address":publisher.local_addr()?.to_string(),"channel":"events","publish":true},
                "listener":{"address":subscriber.local_addr()?.to_string(),"channel":"events","subscribe":true}
            }
        }))?,
    )?;
    let server = thread::spawn(move || {
        let mut stream = accept(&listener, Instant::now() + Duration::from_secs(30))?;
        let mut request = BufReader::new(&mut stream);
        let mut line = String::new();
        request.read_line(&mut line)?;
        assert_eq!(line, "GET /widgets?exact=1 HTTP/1.1\r\n");
        loop {
            line.clear();
            if request.read_line(&mut line)? == 0 || line == "\r\n" {
                break;
            }
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\nmicro")
    });
    let redis_server = thread::spawn(move || -> io::Result<()> {
        let get = b"*2\r\n$3\r\nGET\r\n$9\r\ndesk:item\r\n";
        let set = b"*6\r\n$3\r\nSET\r\n$9\r\ndesk:item\r\n$5\r\n\xc3\xa9\0\r\n\r\n$2\r\nEX\r\n$2\r\n60\r\n$2\r\nNX\r\n";
        let replace = b"*6\r\n$3\r\nSET\r\n$9\r\ndesk:item\r\n$5\r\nother\r\n$2\r\nEX\r\n$2\r\n60\r\n$2\r\nNX\r\n";
        let end = Instant::now() + Duration::from_secs(30);
        for (command, reply) in [
            (get.as_slice(), b"$-1\r\n".as_slice()),
            (set.as_slice(), b"+OK\r\n".as_slice()),
            (replace.as_slice(), b"$-1\r\n".as_slice()),
            (get.as_slice(), b"$5\r\n\xc3\xa9\0\r\n\r\n".as_slice()),
        ] {
            let mut stream = accept(&redis, end)?;
            let mut actual = vec![0; command.len()];
            stream.read_exact(&mut actual)?;
            assert_eq!(actual, command);
            stream.write_all(reply)?;
        }
        Ok(())
    });
    let event_server = thread::spawn(move || -> io::Result<()> {
        let end = Instant::now() + Duration::from_secs(30);
        let ack = b"*3\r\n$9\r\nsubscribe\r\n$6\r\nevents\r\n:1\r\n";
        let message = b"*3\r\n$7\r\nmessage\r\n$6\r\nevents\r\n$5\r\n\xc3\xa9\0\r\n\r\n";
        for attach_message in [true, false] {
            let mut stream = accept(&subscriber, end)?;
            let mut request = [0; b"*2\r\n$9\r\nSUBSCRIBE\r\n$6\r\nevents\r\n".len()];
            stream.read_exact(&mut request)?;
            assert_eq!(&request, b"*2\r\n$9\r\nSUBSCRIBE\r\n$6\r\nevents\r\n");
            if attach_message {
                stream.write_all(&[ack.as_slice(), message.as_slice()].concat())?;
            } else {
                stream.write_all(ack)?;
            }
            assert_eq!(stream.read(&mut [0])?, 0);
        }
        let mut stream = accept(&publisher, end)?;
        const EXPECTED: &[u8] = b"*3\r\n$7\r\nPUBLISH\r\n$6\r\nevents\r\n$5\r\n\xc3\xa9\0\r\n\r\n";
        let mut request = [0; EXPECTED.len()];
        stream.read_exact(&mut request)?;
        assert_eq!(&request, EXPECTED);
        stream.write_all(b":2\r\n")
    });
    let run = std::panic::catch_unwind(|| cli(&["run"], true));
    let served = server.join();
    let redis_served = redis_server.join();
    let events_served = event_server.join();
    assert!(run
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?
        .contains("Gateway Micro loopback passed"));
    served.expect("loopback HTTP server")?;
    redis_served.expect("loopback RESP server")?;
    events_served.expect("loopback Redis event server")?;
    assert!(cli(&["check"], false)?.contains("installation=verified"));
    let lock = fs::read_to_string(app.join("Cargo.lock"))?;
    assert!(!lock.lines().any(|line| matches!(
        line,
        "name = \"redis\"" | "name = \"tokio\"" | "name = \"prebind-gateway-provider\""
    )));
    Ok(())
}
