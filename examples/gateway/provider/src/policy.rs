use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Component, Path};

use prebind::serde::{de, Deserialize, Deserializer};
use prebind::Result;
use reqwest::Url;

use crate::{denied, invalid};

const MAX_POLICY: usize = 64 * 1024;
const MAX_ENTRIES: usize = 16;
pub(crate) const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];

#[derive(Default, Deserialize)]
#[serde(crate = "prebind::serde", default, deny_unknown_fields)]
pub(crate) struct Policy {
    #[serde(deserialize_with = "aliases")]
    pub http: BTreeMap<String, HttpEndpoint>,
    #[serde(deserialize_with = "aliases")]
    pub websockets: BTreeMap<String, WebSocketEndpoint>,
    #[serde(deserialize_with = "aliases")]
    pub databases: BTreeMap<String, Database>,
    #[serde(deserialize_with = "aliases")]
    pub redis: BTreeMap<String, RedisCache>,
    #[serde(deserialize_with = "aliases")]
    pub redis_channels: BTreeMap<String, RedisChannel>,
}

#[derive(Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub(crate) struct HttpEndpoint {
    #[serde(deserialize_with = "http_url")]
    pub url: Url,
    pub methods: Vec<String>,
}

#[derive(Deserialize)]
#[serde(crate = "prebind::serde")]
pub(crate) struct WebSocketEndpoint(#[serde(deserialize_with = "ws_url")] pub Url);

#[derive(Clone, Copy, Deserialize)]
#[serde(crate = "prebind::serde", rename_all = "lowercase")]
pub(crate) enum Engine {
    Postgres,
    Mysql,
}

#[derive(Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub(crate) struct Database {
    pub engine: Engine,
    pub url_env: String,
    #[serde(deserialize_with = "aliases")]
    pub queries: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub(crate) struct RedisCache {
    #[serde(deserialize_with = "redis_address")]
    pub address: SocketAddr,
    pub prefix: String,
    #[serde(default)]
    pub max_ttl_seconds: u32,
}

#[derive(Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub(crate) struct RedisChannel {
    #[serde(deserialize_with = "redis_address")]
    pub address: SocketAddr,
    pub channel: String,
    #[serde(default)]
    pub publish: bool,
    #[serde(default)]
    pub subscribe: bool,
}

impl Policy {
    pub(crate) fn load() -> Result<Self> {
        std::env::var_os("PREBIND_GATEWAY_POLICY")
            .map_or_else(|| Ok(Self::default()), |path| Self::read(Path::new(&path)))
    }

    pub(crate) fn read(path: &Path) -> Result<Self> {
        let file = || invalid("expected an absolute regular Gateway policy file without symlinks");
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return Err(file());
        }
        for (depth, parent) in path.ancestors().enumerate() {
            let metadata = fs::symlink_metadata(parent).map_err(|_| file())?;
            if symlink(&metadata)
                || if depth == 0 {
                    !metadata.is_file()
                } else {
                    !metadata.is_dir()
                }
            {
                return Err(file());
            }
        }
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|file| file.take(MAX_POLICY as u64 + 1).read_to_end(&mut bytes))
            .map_err(|_| invalid("could not read Gateway policy"))?;
        Self::parse(&bytes)
    }

    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_POLICY {
            return Err(invalid("Gateway policy exceeds 64 KiB"));
        }
        let policy: Self =
            prebind::serde_json::from_slice(bytes).map_err(|_| invalid("invalid Gateway policy"))?;
        for entry in policy.http.values() {
            if entry.methods.is_empty()
                || entry.methods.len() > METHODS.len()
                || entry.methods.iter().enumerate().any(|(i, method)| {
                    !METHODS.contains(&method.as_str()) || entry.methods[..i].contains(method)
                })
            {
                return Err(invalid("invalid Gateway HTTP methods"));
            }
        }
        for entry in policy.databases.values() {
            if !entry
                .url_env
                .strip_prefix("PREBIND_GATEWAY_DB_")
                .is_some_and(|name| {
                    !name.is_empty()
                        && name.len() <= 64
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                })
                || entry
                    .queries
                    .values()
                    .any(|sql| sql.trim().is_empty() || sql.len() > 4096 || sql.contains('\0'))
            {
                return Err(invalid("invalid Gateway database policy"));
            }
        }
        for entry in policy.redis.values() {
            if !redis_loopback(entry.address)
                || !cache_token(&entry.prefix, 32)
                || entry.max_ttl_seconds > 86_400
            {
                return Err(invalid("invalid Gateway Redis cache policy"));
            }
        }
        for entry in policy.redis_channels.values() {
            if !redis_loopback(entry.address)
                || !cache_token(&entry.channel, 128)
                || !(entry.publish || entry.subscribe)
            {
                return Err(invalid("invalid Gateway Redis channel policy"));
            }
        }
        Ok(policy)
    }
}

fn redis_loopback(address: SocketAddr) -> bool {
    address.port() != 0
        && match address {
            SocketAddr::V4(address) => *address.ip() == Ipv4Addr::LOCALHOST,
            SocketAddr::V6(address) => {
                *address.ip() == Ipv6Addr::LOCALHOST
                    && address.scope_id() == 0
                    && address.flowinfo() == 0
            }
        }
}

pub(crate) fn cache_token(value: &str, limit: usize) -> bool {
    (1..=limit).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn redis_address<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<SocketAddr, D::Error> {
    let raw = String::deserialize(d)?;
    let invalid = || de::Error::custom("invalid Redis socket address");
    if raw.contains('%') {
        return Err(invalid());
    }
    raw.parse().map_err(|_| invalid())
}

pub(crate) fn selected<'a, V>(map: &'a BTreeMap<String, V>, name: &str) -> Result<&'a V> {
    map.get(name).ok_or_else(denied)
}

pub(crate) fn symlink(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if info.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    info.file_type().is_symlink()
}

fn aliases<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, V>, D::Error> {
    struct Aliases<V>(std::marker::PhantomData<V>);
    impl<'de, V: Deserialize<'de>> de::Visitor<'de> for Aliases<V> {
        type Value = BTreeMap<String, V>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("at most 16 distinct lowercase Gateway aliases")
        }

        fn visit_map<A: de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut aliases = BTreeMap::new();
            while let Some(name) = map.next_key::<String>()? {
                if aliases.len() >= MAX_ENTRIES
                    || name.len() > 64
                    || !name.starts_with(|c: char| c.is_ascii_lowercase())
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    || aliases.contains_key(&name)
                {
                    return Err(de::Error::custom(
                        "invalid, duplicate or too many Gateway aliases",
                    ));
                }
                aliases.insert(name, map.next_value()?);
            }
            Ok(aliases)
        }
    }
    deserializer.deserialize_map(Aliases(std::marker::PhantomData))
}

pub(crate) fn numeric_loopback(host: &str) -> bool {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn parse_endpoint(raw: &str, secure: &str, plaintext: &str) -> Option<Url> {
    let (scheme, rest) = raw.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if raw.len() > 2048
        || raw.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        || authority.is_empty()
        || authority.contains('@')
        || raw.contains('\\')
        || (scheme != secure && scheme != plaintext)
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    (url.fragment().is_none() && (scheme == secure || numeric_loopback(host))).then_some(url)
}

fn http_url<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Url, D::Error> {
    let raw = String::deserialize(d)?;
    parse_endpoint(&raw, "https", "http")
        .ok_or_else(|| de::Error::custom("invalid HTTP destination"))
}

fn ws_url<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Url, D::Error> {
    let raw = String::deserialize(d)?;
    parse_endpoint(&raw, "wss", "ws")
        .ok_or_else(|| de::Error::custom("invalid WebSocket destination"))
}
