use std::env;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::time::Duration;

use link::Result;

pub const WAIT: Duration = Duration::from_secs(10);

#[cfg(not(feature = "direct"))]
#[allow(dead_code)]
pub mod bindings {
    include!(env!("LINK_STUDIO_BINDINGS"));
}

#[cfg(feature = "direct")]
pub use link_studio_provider as bindings;

#[cfg(feature = "direct")]
pub type Studio = bindings::StudioDirect<bindings::Adapter>;
#[cfg(not(feature = "direct"))]
pub type Studio = bindings::StudioClient;
#[cfg(feature = "direct")]
pub type Catalog = link_catalog::CatalogDirect<link_common::Common>;
#[cfg(not(feature = "direct"))]
pub type Catalog = link_catalog::CatalogClient;

pub struct Pinned {
    pub path: PathBuf,
    pub pin: String,
}

impl Pinned {
    pub fn env(name: &str) -> Result<Self> {
        let path_key = format!("LINK_{name}_PROVIDER");
        let pin_key = format!("LINK_{name}_PIN");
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
    fn spawn(self) -> Result<link::Runtime> {
        link::Runtime::spawn(&self.path, &self.pin, WAIT)
    }
}

#[cfg(feature = "direct")]
pub fn connect() -> Result<(Studio, Catalog)> {
    Ok((bindings::direct(), link_common::direct()))
}

#[cfg(not(feature = "direct"))]
pub fn connect() -> Result<(Studio, Catalog)> {
    Ok((
        Studio::resolve(Pinned::env("STUDIO")?.spawn()?)?,
        Catalog::resolve(Pinned::env("CATALOG")?.spawn()?)?,
    ))
}
