#![forbid(unsafe_code)]

mod contract;
mod database;
mod policy;
mod redis;
#[cfg(test)]
mod tests;
mod web;

use std::collections::BTreeMap;
use std::future::Future;
use std::io::{self, ErrorKind};
use std::time::Duration;

use prebind::{Bytes, Result};
use prebind_resources::{Pool, PoolKey};
use tokio::runtime::Runtime;

use contract::{Gateway, GatewayService, HttpReply, SocketId, SubscriptionId};
use policy::{selected, Policy};

const DEADLINE: Duration = Duration::from_secs(2);

struct Adapter {
    runtime: Runtime,
    policy: Policy,
    http: reqwest::Client,
    sockets: Pool<web::Socket>,
    databases: BTreeMap<String, database::Connection>,
    subscriptions: Pool<redis::Subscription>,
}

impl Adapter {
    fn new(policy: Policy) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .pool_max_idle_per_host(1)
            .timeout(DEADLINE)
            .build()
            .map_err(|_| failed("HTTP client setup"))?;
        Ok(Self {
            runtime,
            policy,
            http,
            sockets: Pool::default(),
            databases: BTreeMap::new(),
            subscriptions: Pool::default(),
        })
    }

    fn socket_call<T>(
        &mut self,
        id: SocketId,
        call: impl AsyncFnOnce(&mut web::Socket) -> Result<T>,
    ) -> Result<T> {
        let key = id.into();
        let socket = self.sockets.get_mut(key)?;
        let result = deadline(&self.runtime, call(socket));
        if result.is_err() {
            let _ = self.sockets.remove(key);
        }
        result
    }
}

impl Gateway for Adapter {
    fn http_request(
        &mut self,
        endpoint: String,
        method: String,
        headers: BTreeMap<String, String>,
        body: Bytes,
    ) -> Result<HttpReply> {
        let config = selected(&self.policy.http, &endpoint)?;
        if !config.methods.contains(&method) {
            return Err(denied());
        }
        deadline(
            &self.runtime,
            web::request(&self.http, &config.url, method, headers, body.0),
        )
    }

    fn ws_open(&mut self, endpoint: String) -> Result<SocketId> {
        let config = selected(&self.policy.websockets, &endpoint)?;
        self.sockets.check_insert(web::SOCKET_BUDGET)?;
        let socket = deadline(&self.runtime, web::open(&config.0))?;
        self.sockets
            .insert(socket, web::SOCKET_BUDGET)
            .map(Into::into)
    }

    fn ws_send(&mut self, id: SocketId, text: String) -> Result<()> {
        self.socket_call(id, async |socket| web::send(socket, text).await)
    }

    fn ws_receive(&mut self, id: SocketId) -> Result<String> {
        self.socket_call(id, web::receive)
    }

    fn ws_close(&mut self, id: SocketId) -> Result<()> {
        let mut socket = self.sockets.remove(id.into())?;
        deadline(&self.runtime, web::close(&mut socket))
    }

    fn db_query(
        &mut self,
        database: String,
        query: String,
        parameter: String,
    ) -> Result<Vec<String>> {
        let config = selected(&self.policy.databases, &database)?;
        let sql = selected(&config.queries, &query)?;
        if parameter.len() > 16 * 1024 {
            return Err(invalid("Gateway database parameter exceeds 16 KiB"));
        }
        deadline(&self.runtime, async {
            let pool = match self.databases.entry(database) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(database::Connection::open(config)?)
                }
            };
            pool.query(sql, parameter).await
        })
    }

    fn redis_get(&mut self, cache: String, key: String) -> Result<Option<Bytes>> {
        let config = selected(&self.policy.redis, &cache)?;
        deadline(&self.runtime, redis::get(config, &key))
    }

    fn redis_put_if_absent(
        &mut self,
        cache: String,
        key: String,
        value: Bytes,
        ttl_seconds: u32,
    ) -> Result<bool> {
        let config = selected(&self.policy.redis, &cache)?;
        deadline(
            &self.runtime,
            redis::put_if_absent(config, &key, &value, ttl_seconds),
        )
    }

    fn redis_publish(&mut self, endpoint: String, value: Bytes) -> Result<u64> {
        let config = selected(&self.policy.redis_channels, &endpoint)?;
        if !config.publish {
            return Err(denied());
        }
        deadline(&self.runtime, redis::publish(config, &value))
    }

    fn redis_subscribe(&mut self, endpoint: String) -> Result<SubscriptionId> {
        let config = selected(&self.policy.redis_channels, &endpoint)?;
        if !config.subscribe {
            return Err(denied());
        }
        self.subscriptions
            .check_insert(redis::SUBSCRIPTION_BUDGET)?;
        let subscription = deadline(&self.runtime, redis::Subscription::open(config))?;
        self.subscriptions
            .insert(subscription, redis::SUBSCRIPTION_BUDGET)
            .map(Into::into)
    }

    fn redis_receive(&mut self, id: SubscriptionId) -> Result<Bytes> {
        let key = id.into();
        let subscription = self.subscriptions.get_mut(key)?;
        let result = deadline(&self.runtime, subscription.receive());
        if result.is_err() {
            let _ = self.subscriptions.remove(key);
        }
        result
    }

    fn redis_unsubscribe(&mut self, id: SubscriptionId) -> Result<()> {
        self.subscriptions.remove(id.into()).map(drop)
    }
}

impl From<PoolKey> for SubscriptionId {
    fn from(key: PoolKey) -> Self {
        Self {
            session: key.session,
            slot: key.slot,
            generation: key.generation,
        }
    }
}

impl From<SubscriptionId> for PoolKey {
    fn from(id: SubscriptionId) -> Self {
        Self {
            session: id.session,
            slot: id.slot,
            generation: id.generation,
        }
    }
}

impl From<PoolKey> for SocketId {
    fn from(key: PoolKey) -> Self {
        Self {
            session: key.session,
            slot: key.slot,
            generation: key.generation,
        }
    }
}

impl From<SocketId> for PoolKey {
    fn from(id: SocketId) -> Self {
        Self {
            session: id.session,
            slot: id.slot,
            generation: id.generation,
        }
    }
}

fn deadline<T>(runtime: &Runtime, work: impl Future<Output = Result<T>>) -> Result<T> {
    runtime.block_on(async {
        tokio::time::timeout(DEADLINE, work)
            .await
            .map_err(|_| io::Error::new(ErrorKind::TimedOut, "Gateway deadline exceeded"))?
    })
}

fn denied() -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        "Gateway operation denied by policy",
    )
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn failed(operation: &'static str) -> io::Error {
    io::Error::other(format!("Gateway {operation} failed"))
}

fn main() -> Result<()> {
    prebind::serve(GatewayService(Adapter::new(Policy::load()?)?))
}
