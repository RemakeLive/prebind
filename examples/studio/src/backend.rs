use std::env;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::time::Duration;

use prebind::Result;
#[cfg(feature = "composed")]
use prebind_catalog as _;

pub const WAIT: Duration = Duration::from_secs(10);

#[cfg(not(feature = "direct"))]
#[allow(dead_code)]
pub mod bindings {
    include!(env!("PREBIND_STUDIO_BINDINGS"));
}

#[cfg(feature = "direct")]
pub use prebind_studio_provider as bindings;

#[cfg(feature = "direct")]
pub type Studio = bindings::StudioDirect<bindings::Adapter>;
#[cfg(not(feature = "direct"))]
pub type Studio = bindings::StudioClient;
#[cfg(all(feature = "direct", not(feature = "composed")))]
pub type Catalog = prebind_catalog::CatalogDirect<prebind_common::Common>;
#[cfg(not(any(feature = "direct", feature = "composed")))]
pub type Catalog = prebind_catalog::CatalogClient;

pub struct Pinned {
    pub path: PathBuf,
    pub pin: String,
}

impl Pinned {
    pub fn env(name: &str) -> Result<Self> {
        let path_key = format!("PREBIND_{name}_PROVIDER");
        let pin_key = format!("PREBIND_{name}_PIN");
        let path = env::var_os(&path_key)
            .filter(|path| !path.is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("set {path_key} to the trusted local executable"),
                )
            })?;
        let pin = env::var(&pin_key)
            .ok()
            .filter(|pin| pin.len() == 64 && pin.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("set {pin_key} to its independently authorized SHA-256"),
                )
            })?;
        Ok(Self {
            path: path.into(),
            pin,
        })
    }

    #[cfg(not(feature = "direct"))]
    fn spawn(self) -> Result<prebind::Runtime> {
        prebind::Runtime::spawn(&self.path, &self.pin, WAIT)
    }
}

#[cfg(feature = "direct")]
pub fn connect_studio() -> Result<Studio> {
    Ok(bindings::direct())
}

#[cfg(not(feature = "direct"))]
pub fn connect_studio() -> Result<Studio> {
    Studio::resolve(Pinned::env("STUDIO")?.spawn()?)
}

#[cfg(all(feature = "direct", not(feature = "composed")))]
pub fn connect_catalog() -> Result<Catalog> {
    Ok(prebind_common::direct())
}

#[cfg(not(any(feature = "direct", feature = "composed")))]
pub fn connect_catalog() -> Result<Catalog> {
    Catalog::resolve(Pinned::env("CATALOG")?.spawn()?)
}

pub struct ProviderStatus {
    pub contract: prebind::Contract,
    pub pid: Option<u32>,
    pub rss_kib: Option<u64>,
    pub metrics: Option<prebind::RuntimeSnapshot>,
    pub direct: bool,
}

pub fn status(runtime: &mut prebind::Runtime) -> ProviderStatus {
    let pid = runtime.provider_pid();
    ProviderStatus {
        contract: runtime.contract().clone(),
        pid,
        rss_kib: pid.and_then(rss),
        metrics: runtime.metrics(),
        direct: false,
    }
}

#[cfg(feature = "direct")]
pub fn direct_status(contract: prebind::Contract) -> ProviderStatus {
    ProviderStatus {
        contract,
        pid: None,
        rss_kib: None,
        metrics: None,
        direct: true,
    }
}

pub fn rss(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        use std::io::Read;
        let mut status = String::new();
        std::fs::File::open(format!("/proc/{pid}/status"))
            .ok()?
            .take(16 * 1024)
            .read_to_string(&mut status)
            .ok()?;
        status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?
            .split_ascii_whitespace()
            .next()?
            .parse()
            .ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}
