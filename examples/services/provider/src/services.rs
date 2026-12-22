use std::future::Future;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Instant;

use axum::{body::Bytes, extract::DefaultBodyLimit, routing::post, serve::Listener, Router};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use sqlx::{Connection, SqliteConnection};
use tokio::net::{TcpListener, TcpStream};

use crate::{bounded, external, DEADLINE, MAX_BYTES};

struct SingleListener(Option<TcpListener>, SocketAddr);

impl Listener for SingleListener {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (TcpStream, SocketAddr) {
        match self.0.take() {
            Some(mut listener) => Listener::accept(&mut listener).await,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.1)
    }
}

fn local<T>(operation: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(DEADLINE, operation)
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "local service deadline exceeded")
                })?
        })
}

pub fn echo(body: Vec<u8>) -> io::Result<Vec<u8>> {
    local(async {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let app = Router::new()
            .route("/echo", post(|body: Bytes| async { body }))
            .layer(DefaultBodyLimit::max(MAX_BYTES));
        let client = reqwest::Client::builder()
            .no_proxy()
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(DEADLINE)
            .build()
            .map_err(external)?;
        let request = async {
            let mut response = client
                .post(format!("http://{address}/echo"))
                .header(reqwest::header::CONNECTION, "close")
                .body(body)
                .send()
                .await
                .map_err(external)?
                .error_for_status()
                .map_err(external)?;
            let mut data = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(external)? {
                bounded(data.len().saturating_add(chunk.len()))?;
                data.extend_from_slice(&chunk);
            }
            Ok(data)
        };
        tokio::select! {
            result = request => result,
            result = async { axum::serve(SingleListener(Some(listener), address), app).await } => {
                result?;
                Err(io::Error::other("loopback listener stopped before echo completed"))
            }
        }
    })
}

pub fn group_totals(values: Vec<i32>) -> io::Result<i64> {
    local(async {
        let mut conn = SqliteConnection::connect("sqlite::memory:")
            .await
            .map_err(external)?;
        let mut tx = conn.begin().await.map_err(external)?;
        sqlx::query("CREATE TABLE samples(value INTEGER NOT NULL)")
            .execute(&mut *tx)
            .await
            .map_err(external)?;
        for value in values {
            sqlx::query("INSERT INTO samples(value) VALUES (?)")
                .bind(value)
                .execute(&mut *tx)
                .await
                .map_err(external)?;
        }
        let total = sqlx::query_scalar("SELECT COALESCE(SUM(total), 0) FROM (SELECT SUM(value) AS total FROM samples GROUP BY value)")
            .fetch_one(&mut *tx).await.map_err(external)?;
        tx.commit().await.map_err(external)?;
        conn.close().await.map_err(external)?;
        Ok(total)
    })
}

pub fn notify_roundtrip(data: &[u8]) -> io::Result<bool> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("prebind-notify-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("fixture");
    let (sender, receiver) = mpsc::sync_channel(16);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let _ = sender.try_send(event);
    })
    .map_err(external)?;
    watcher
        .watch(&root, RecursiveMode::NonRecursive)
        .map_err(external)?;
    let start = Instant::now();
    {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;
        file.write_all(data)?;
    }
    for _ in 0..64 {
        match receiver.recv_timeout(DEADLINE.saturating_sub(start.elapsed())) {
            Ok(Ok(event))
                if matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_))
                    && event.paths.iter().any(|changed| changed == &path) =>
            {
                return Ok(true)
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => return Err(external(error)),
            Err(RecvTimeoutError::Timeout) => return Ok(false),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "file watcher stopped",
                ))
            }
        }
    }
    Ok(false)
}
