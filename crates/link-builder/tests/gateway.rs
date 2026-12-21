#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn prepared_gateway_is_policy_gated_in_a_micro_project() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("client");
    let policy = root.join("gateway policy.json");
    let command = |args: &[&str], configured: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_link-builder"));
        cmd.current_dir(if args[0] == "new" { &root } else { &app })
            .env("CARGO_NET_OFFLINE", "true")
            .env("LINK_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", root.join("target"))
            .env_remove("LINK_GATEWAY_POLICY")
            .args(args);
        if configured {
            cmd.env("LINK_GATEWAY_POLICY", &policy);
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
    cli(&["new", "client", "--profile", "micro"], false)?;
    assert!(cli(&["prepare", "gateway"], false)?.contains("provider=gateway"));
    cli(&["add", "gateway"], false)?;
    cli(&["install"], false)?;
    assert!(cli(&["check"], false)?.contains("installation=verified"));
    for method in [
        "gateway.ws_open",
        "gateway.ws_send",
        "gateway.ws_receive",
        "gateway.ws_close",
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
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.link/modules.rs");
fn main() -> link::Result<()> {
    gateway::with(|api| {
        assert!(api.http_request("http://127.0.0.1/".into(), "GET".into(), Default::default(), Vec::new().into()).is_err());
        let error = gateway::WebSocket::open(api, "missing".into()).err()
            .expect("unconfigured WebSocket endpoint should fail");
        assert!(error.to_string().contains("denied by policy"));
        assert!(api.db_query("missing".into(), "lookup".into(), "synthetic".into()).is_err());
        let reply = api.http_request("widgets".into(), "GET".into(), Default::default(), Vec::new().into());
        if std::env::var_os("LINK_GATEWAY_POLICY").is_some() {
            let reply = reply?;
            assert_eq!(reply.status, 200);
            assert_eq!(reply.content_type.as_deref(), Some("text/plain"));
            assert_eq!(&reply.body[..], b"micro");
            println!("Gateway Micro loopback passed");
        } else {
            assert!(reply.unwrap_err().to_string().contains("denied by policy"));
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
    fs::write(
        &policy,
        link::serde_json::to_vec(&link::json!({
            "http":{"widgets":{"url":format!("http://{}/widgets?exact=1", listener.local_addr()?),"methods":["GET"]}}
        }))?,
    )?;
    let server = thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(30);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < end => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return Err(error),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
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
    let run = std::panic::catch_unwind(|| cli(&["run"], true));
    let served = server.join().expect("loopback HTTP server");
    assert!(run
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?
        .contains("Gateway Micro loopback passed"));
    served?;
    assert!(cli(&["check"], false)?.contains("installation=verified"));
    Ok(())
}
