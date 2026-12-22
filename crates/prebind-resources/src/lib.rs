#![forbid(unsafe_code)]
//! Typed handles and borrowed clients for an explicitly pinned resource provider.

mod pool;

use std::path::Path;
use std::time::Duration;

use prebind::{Bytes, Result, Runtime};

pub use pool::{Pool, PoolKey, MAX_RESOURCES, MAX_RETAINED_BYTES};

macro_rules! resource_id {
    ($name:ident) => {
        #[prebind::data]
        #[derive(Clone, Debug, Eq, PartialEq)]
        pub struct $name {
            pub session: u64,
            pub slot: u32,
            pub generation: u64,
        }

        impl From<PoolKey> for $name {
            fn from(key: PoolKey) -> Self {
                Self {
                    session: key.session,
                    slot: key.slot,
                    generation: key.generation,
                }
            }
        }

        impl From<$name> for PoolKey {
            fn from(id: $name) -> Self {
                Self {
                    session: id.session,
                    slot: id.slot,
                    generation: id.generation,
                }
            }
        }
    };
}

resource_id!(DatabaseId);
resource_id!(RegexId);
resource_id!(ImageId);
resource_id!(AudioId);

#[prebind::data]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub values: Vec<Option<String>>,
}

#[prebind::library(name = "resources", version = 1)]
pub trait Resources {
    fn db_open(&mut self, path: String) -> Result<DatabaseId>;
    fn db_execute(&mut self, id: DatabaseId, sql: String, params: Vec<String>) -> Result<u64>;
    fn db_query(
        &mut self,
        id: DatabaseId,
        sql: String,
        params: Vec<String>,
        limit: u32,
    ) -> Result<Vec<Row>>;
    fn db_close(&mut self, id: DatabaseId) -> Result<()>;

    fn regex_compile(&mut self, pattern: String) -> Result<RegexId>;
    fn regex_test(&mut self, id: RegexId, text: String) -> Result<bool>;
    fn regex_find(&mut self, id: RegexId, text: String) -> Result<Option<String>>;
    fn regex_close(&mut self, id: RegexId) -> Result<()>;

    fn image_load(&mut self, png: Bytes) -> Result<ImageId>;
    fn image_resize(&mut self, id: ImageId, width: u32, height: u32) -> Result<()>;
    fn image_blur(&mut self, id: ImageId, sigma: f32) -> Result<()>;
    fn image_encode(&mut self, id: ImageId) -> Result<Bytes>;
    fn image_close(&mut self, id: ImageId) -> Result<()>;

    fn audio_load(&mut self, wav: Bytes) -> Result<AudioId>;
    fn audio_gain(&mut self, id: AudioId, gain: f32) -> Result<()>;
    fn audio_encode(&mut self, id: AudioId) -> Result<Bytes>;
    fn audio_close(&mut self, id: AudioId) -> Result<()>;

    fn http_get(&mut self, url: String) -> Result<Bytes>;
}

/// Start the explicitly authorized resource provider as a child process.
pub fn connect(path: &Path, pin: &str) -> Result<ResourcesClient> {
    ResourcesClient::resolve(Runtime::spawn(path, pin, Duration::from_secs(10))?)
}

macro_rules! handle {
    ($name:ident, $id:ident, $close:ident) => {
        #[must_use]
        pub struct $name<'a> {
            client: &'a mut ResourcesClient,
            id: Option<$id>,
        }

        impl $name<'_> {
            fn id(&self) -> $id {
                self.id.as_ref().expect("resource open").clone()
            }

            fn close_once(&mut self) -> Result<()> {
                if let Some(id) = self.id.take() {
                    self.client.$close(id)?;
                }
                Ok(())
            }

            /// Close the provider resource and return any error.
            pub fn close(mut self) -> Result<()> {
                self.close_once()
            }
        }

        impl Drop for $name<'_> {
            fn drop(&mut self) {
                let _ = self.close_once();
            }
        }
    };
}

handle!(Database, DatabaseId, db_close);
handle!(Regex, RegexId, regex_close);
handle!(Image, ImageId, image_close);
handle!(Audio, AudioId, audio_close);

impl<'a> Database<'a> {
    pub fn open(client: &'a mut ResourcesClient, path: String) -> Result<Self> {
        let id = client.db_open(path)?;
        Ok(Self {
            client,
            id: Some(id),
        })
    }

    pub fn execute(&mut self, sql: String, params: Vec<String>) -> Result<u64> {
        self.client.db_execute(self.id(), sql, params)
    }

    pub fn query(&mut self, sql: String, params: Vec<String>, limit: u32) -> Result<Vec<Row>> {
        self.client.db_query(self.id(), sql, params, limit)
    }
}

impl<'a> Regex<'a> {
    pub fn compile(client: &'a mut ResourcesClient, pattern: String) -> Result<Self> {
        let id = client.regex_compile(pattern)?;
        Ok(Self {
            client,
            id: Some(id),
        })
    }

    pub fn test(&mut self, text: String) -> Result<bool> {
        self.client.regex_test(self.id(), text)
    }

    pub fn find(&mut self, text: String) -> Result<Option<String>> {
        self.client.regex_find(self.id(), text)
    }
}

impl<'a> Image<'a> {
    pub fn load(client: &'a mut ResourcesClient, png: Bytes) -> Result<Self> {
        let id = client.image_load(png)?;
        Ok(Self {
            client,
            id: Some(id),
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.client.image_resize(self.id(), width, height)
    }

    pub fn blur(&mut self, sigma: f32) -> Result<()> {
        self.client.image_blur(self.id(), sigma)
    }

    pub fn encode(&mut self) -> Result<Bytes> {
        self.client.image_encode(self.id())
    }
}

impl<'a> Audio<'a> {
    pub fn load(client: &'a mut ResourcesClient, wav: Bytes) -> Result<Self> {
        let id = client.audio_load(wav)?;
        Ok(Self {
            client,
            id: Some(id),
        })
    }

    pub fn gain(&mut self, gain: f32) -> Result<()> {
        self.client.audio_gain(self.id(), gain)
    }

    pub fn encode(&mut self) -> Result<Bytes> {
        self.client.audio_encode(self.id())
    }
}
