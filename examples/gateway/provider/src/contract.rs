use std::collections::BTreeMap;

use prebind::{Bytes, Result};

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Bytes,
}

#[prebind::data]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SocketId {
    pub session: u64,
    pub slot: u32,
    pub generation: u64,
}

#[prebind::data]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubscriptionId {
    pub session: u64,
    pub slot: u32,
    pub generation: u64,
}

/// Outbound HTTP, WebSocket, database and cache calls to destinations selected by local policy.
#[prebind::library(name = "gateway", version = 1)]
pub trait Gateway {
    fn http_request(
        &mut self,
        endpoint: String,
        method: String,
        headers: BTreeMap<String, String>,
        body: Bytes,
    ) -> Result<HttpReply>;
    fn ws_open(&mut self, endpoint: String) -> Result<SocketId>;
    fn ws_send(&mut self, id: SocketId, text: String) -> Result<()>;
    fn ws_receive(&mut self, id: SocketId) -> Result<String>;
    fn ws_close(&mut self, id: SocketId) -> Result<()>;
    fn db_query(
        &mut self,
        database: String,
        query: String,
        parameter: String,
    ) -> Result<Vec<String>>;
    fn redis_get(&mut self, cache: String, key: String) -> Result<Option<Bytes>>;
    fn redis_put_if_absent(
        &mut self,
        cache: String,
        key: String,
        value: Bytes,
        ttl_seconds: u32,
    ) -> Result<bool>;
    fn redis_publish(&mut self, endpoint: String, value: Bytes) -> Result<u64>;
    fn redis_subscribe(&mut self, endpoint: String) -> Result<SubscriptionId>;
    fn redis_receive(&mut self, id: SubscriptionId) -> Result<Bytes>;
    fn redis_unsubscribe(&mut self, id: SubscriptionId) -> Result<()>;
}
