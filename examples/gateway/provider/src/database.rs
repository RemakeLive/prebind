use std::env;

use futures_util::TryStreamExt;
use prebind::Result;
use reqwest::Url;
use sqlx::mysql::{MySqlConnectOptions, MySqlPoolOptions, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::{Column, ConnectOptions, Either, Executor, MySqlPool, PgPool, Row, Statement, Type};

use crate::policy::{numeric_loopback, Database, Engine};
use crate::{failed, invalid, DEADLINE};

const MAX_ROWS: usize = 128;
const MAX_BYTES: usize = 128 * 1024;

pub(crate) enum Connection {
    Postgres(PgPool),
    Mysql(MySqlPool),
}

impl Connection {
    pub(crate) fn open(config: &Database) -> Result<Self> {
        let raw = env::var(&config.url_env)
            .map_err(|_| invalid("Gateway database secret is unavailable"))?;
        let destination = Destination::parse(config.engine, &raw)?;
        let Destination {
            host,
            port,
            username,
            password,
            database,
            plaintext,
        } = destination;
        Ok(match config.engine {
            Engine::Postgres => {
                if ["PGSSLROOTCERT", "PGSSLCERT", "PGSSLKEY", "PGOPTIONS"]
                    .iter()
                    .any(|var| env::var_os(var).is_some())
                {
                    return Err(invalid(
                        "ambient PostgreSQL TLS and session overrides are not supported",
                    ));
                }
                let options = PgConnectOptions::new_without_pgpass()
                    .host(&host)
                    .port(port)
                    .username(&username)
                    .password(&password)
                    .database(&database)
                    .application_name("prebind-gateway")
                    .options([("statement_timeout", "2000")])
                    .ssl_mode(if plaintext {
                        PgSslMode::Disable
                    } else {
                        PgSslMode::VerifyFull
                    })
                    .disable_statement_logging();
                Self::Postgres(
                    PgPoolOptions::new()
                        .max_connections(2)
                        .acquire_timeout(DEADLINE)
                        .connect_lazy_with(options),
                )
            }
            Engine::Mysql => {
                let options = MySqlConnectOptions::new()
                    .host(&host)
                    .port(port)
                    .username(&username)
                    .password(&password)
                    .database(&database)
                    .ssl_mode(if plaintext {
                        MySqlSslMode::Disabled
                    } else {
                        MySqlSslMode::VerifyIdentity
                    })
                    .disable_statement_logging();
                Self::Mysql(
                    MySqlPoolOptions::new()
                        .max_connections(2)
                        .acquire_timeout(DEADLINE)
                        .connect_lazy_with(options),
                )
            }
        })
    }

    pub(crate) async fn query(&self, sql: &str, parameter: String) -> Result<Vec<String>> {
        let mut result = Rows::default();
        macro_rules! query {
            ($pool:expr) => {{
                let mut conn = $pool
                    .acquire()
                    .await
                    .map_err(|_| failed("database connection"))?;
                let statement = conn
                    .prepare(sql)
                    .await
                    .map_err(|_| failed("database preparation"))?;
                check_shape(&statement)?;
                let mut rows = statement.query().bind(parameter).fetch(&mut *conn);
                while let Some(row) = rows
                    .try_next()
                    .await
                    .map_err(|_| failed("database query"))?
                {
                    result.push(
                        row.try_get::<&str, _>(0)
                            .map_err(|_| failed("database text column"))?,
                    )?;
                }
            }};
        }
        match self {
            Self::Postgres(pool) => query!(pool),
            Self::Mysql(pool) => query!(pool),
        }
        Ok(result.values)
    }
}

fn check_shape<'q, S: Statement<'q>>(statement: &S) -> Result<()>
where
    String: Type<S::Database>,
{
    let params = statement.parameters().map(|params| match params {
        Either::Left(types) => types.len(),
        Either::Right(count) => count,
    });
    if params != Some(1)
        || statement.columns().len() != 1
        || !<String as Type<S::Database>>::compatible(statement.columns()[0].type_info())
    {
        return Err(invalid(
            "Gateway query requires one parameter and one text column",
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Rows {
    values: Vec<String>,
    bytes: usize,
}

impl Rows {
    fn push(&mut self, value: &str) -> Result<()> {
        if self.values.len() >= MAX_ROWS || value.len() > MAX_BYTES - self.bytes {
            return Err(invalid(
                "Gateway database result exceeds 128 rows or 128 KiB",
            ));
        }
        self.bytes += value.len();
        self.values.push(value.to_owned());
        Ok(())
    }
}

pub(crate) struct Destination {
    host: String,
    port: u16,
    username: String,
    password: String,
    database: String,
    pub(crate) plaintext: bool,
}

impl Destination {
    pub(crate) fn parse(engine: Engine, raw: &str) -> Result<Self> {
        let reject = || invalid("invalid Gateway database destination");
        if raw.len() > 4096
            || raw.contains('\\')
            || raw.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err(reject());
        }
        let url = Url::parse(raw).map_err(|_| reject())?;
        let (port, verify, disable) = match (engine, url.scheme()) {
            (Engine::Postgres, "postgres" | "postgresql") => {
                (5432, "sslmode=verify-full", "sslmode=disable")
            }
            (Engine::Mysql, "mysql") => (3306, "ssl-mode=verify_identity", "ssl-mode=disabled"),
            _ => return Err(reject()),
        };
        let host = url.host_str().ok_or_else(reject)?;
        if url.fragment().is_some()
            || url.username().is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':' | b'[' | b']'))
        {
            return Err(reject());
        }
        let loopback = numeric_loopback(host);
        let plaintext = match url.query() {
            None => loopback,
            Some(mode) if mode == verify => false,
            Some(mode) if mode == disable && loopback => true,
            _ => return Err(reject()),
        };
        let database = url
            .path()
            .strip_prefix('/')
            .filter(|part| !part.is_empty() && !part.contains('/'))
            .ok_or_else(reject)?;
        Ok(Self {
            host: host.trim_matches(['[', ']']).into(),
            port: url.port().unwrap_or(port),
            username: decode(url.username()).ok_or_else(reject)?,
            password: decode(url.password().unwrap_or_default()).ok_or_else(reject)?,
            database: decode(database).ok_or_else(reject)?,
            plaintext,
        })
    }
}

fn decode(encoded: &str) -> Option<String> {
    let mut encoded = encoded.as_bytes().iter().copied();
    let mut decoded = Vec::new();
    while let Some(byte) = encoded.next() {
        if byte == b'%' {
            let high = char::from(encoded.next()?).to_digit(16)? as u8;
            let low = char::from(encoded.next()?).to_digit(16)? as u8;
            decoded.push(high * 16 + low);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded)
        .ok()
        .filter(|value| !value.chars().any(char::is_control))
}
