#![forbid(unsafe_code)]

mod media;
mod sqlite;

use std::io::{self, ErrorKind, Read};
use std::time::Duration;

use image::{imageops, RgbaImage};
use prebind::{Bytes, Result};
use prebind_resources::{
    AudioId, DatabaseId, ImageId, Pool, RegexId, Resources, ResourcesDirect, Row,
};
use regex::{Regex, RegexBuilder};

const MAX_BODY: usize = 512 * 1024;
const MAX_PATTERN: usize = 4096;
const MAX_TEXT: usize = 256 * 1024;
const REGEX_CHARGE: usize = 512 * 1024;

pub use sqlite::{Cell, MAX_SQLITE_PARAMS};

pub struct Engines {
    db: Pool<rusqlite::Connection>,
    regex: Pool<Regex>,
    images: Pool<RgbaImage>,
    audio: Pool<media::Audio>,
    http: ureq::Agent,
}

pub fn direct() -> ResourcesDirect<Engines> {
    ResourcesDirect(Engines::default())
}

impl Engines {
    pub fn execute_typed(&self, id: DatabaseId, sql: String, params: Vec<Cell>) -> Result<u64> {
        sqlite::execute_typed(self.db.get(id.into())?, &sql, &params)
    }

    pub fn query_typed(
        &self,
        id: DatabaseId,
        sql: String,
        params: Vec<Cell>,
        limit: u32,
    ) -> Result<Vec<Vec<Cell>>> {
        sqlite::query_typed(self.db.get(id.into())?, &sql, &params, limit)
    }
}

impl Default for Engines {
    fn default() -> Self {
        Self {
            db: Pool::default(),
            regex: Pool::default(),
            images: Pool::default(),
            audio: Pool::default(),
            http: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(4))
                .timeout_connect(Duration::from_secs(2))
                .redirects(0)
                .try_proxy_from_env(false)
                .build(),
        }
    }
}

fn input(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn invalid_data(error: impl ToString) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error.to_string())
}

impl Resources for Engines {
    fn db_open(&mut self, path: String) -> Result<DatabaseId> {
        self.db.check_insert(sqlite::CHARGE)?;
        self.db
            .insert(sqlite::open(&path)?, sqlite::CHARGE)
            .map(Into::into)
    }

    fn db_execute(&mut self, id: DatabaseId, sql: String, params: Vec<String>) -> Result<u64> {
        sqlite::execute(self.db.get(id.into())?, &sql, &params)
    }

    fn db_query(
        &mut self,
        id: DatabaseId,
        sql: String,
        params: Vec<String>,
        limit: u32,
    ) -> Result<Vec<Row>> {
        sqlite::query(self.db.get(id.into())?, &sql, &params, limit)
    }

    fn db_close(&mut self, id: DatabaseId) -> Result<()> {
        self.db
            .remove(id.into())?
            .close()
            .map_err(|(_, error)| io::Error::other(error))
    }

    fn regex_compile(&mut self, pattern: String) -> Result<RegexId> {
        if pattern.len() > MAX_PATTERN {
            return Err(input("regex exceeds 4 KiB"));
        }
        self.regex.check_insert(REGEX_CHARGE)?;
        let regex = RegexBuilder::new(&pattern)
            .size_limit(256 * 1024)
            .dfa_size_limit(64 * 1024)
            .nest_limit(64)
            .build()
            .map_err(invalid_data)?;
        self.regex.insert(regex, REGEX_CHARGE).map(Into::into)
    }

    fn regex_test(&mut self, id: RegexId, text: String) -> Result<bool> {
        if text.len() > MAX_TEXT {
            return Err(input("regex text exceeds 256 KiB"));
        }
        Ok(self.regex.get(id.into())?.is_match(&text))
    }

    fn regex_find(&mut self, id: RegexId, text: String) -> Result<Option<String>> {
        if text.len() > MAX_TEXT {
            return Err(input("regex text exceeds 256 KiB"));
        }
        Ok(self
            .regex
            .get(id.into())?
            .find(&text)
            .map(|m| m.as_str().into()))
    }

    fn regex_close(&mut self, id: RegexId) -> Result<()> {
        self.regex.remove(id.into()).map(drop)
    }

    fn image_load(&mut self, png: Bytes) -> Result<ImageId> {
        self.images.check_insert(0)?;
        let (image, bytes) = media::decode_png(png, |bytes| self.images.check_insert(bytes))?;
        self.images.insert(image, bytes).map(Into::into)
    }

    fn image_resize(&mut self, id: ImageId, width: u32, height: u32) -> Result<()> {
        let key = id.into();
        let bytes = media::image_bytes(width, height)?;
        self.images.check_replace(key, bytes)?;
        let image = imageops::resize(
            self.images.get(key)?,
            width,
            height,
            imageops::FilterType::Triangle,
        );
        self.images.replace(key, image, bytes)
    }

    fn image_blur(&mut self, id: ImageId, sigma: f32) -> Result<()> {
        if !sigma.is_finite() || !(0.0..=8.0).contains(&sigma) {
            return Err(input("blur sigma must be finite and between 0 and 8"));
        }
        let key = id.into();
        let current = self.images.get(key)?;
        if sigma == 0.0 {
            return Ok(());
        }
        let bytes = media::image_bytes(current.width(), current.height())?;
        let image = imageops::blur(current, sigma);
        self.images.replace(key, image, bytes)
    }

    fn image_encode(&mut self, id: ImageId) -> Result<Bytes> {
        media::encode_png(self.images.get(id.into())?)
    }

    fn image_close(&mut self, id: ImageId) -> Result<()> {
        self.images.remove(id.into()).map(drop)
    }

    fn audio_load(&mut self, wav: Bytes) -> Result<AudioId> {
        self.audio.check_insert(0)?;
        let (audio, bytes) = media::Audio::decode(wav, |bytes| self.audio.check_insert(bytes))?;
        self.audio.insert(audio, bytes).map(Into::into)
    }

    fn audio_gain(&mut self, id: AudioId, gain: f32) -> Result<()> {
        self.audio.get_mut(id.into())?.gain(gain)
    }

    fn audio_encode(&mut self, id: AudioId) -> Result<Bytes> {
        self.audio.get(id.into())?.encode()
    }

    fn audio_close(&mut self, id: AudioId) -> Result<()> {
        self.audio.remove(id.into()).map(drop)
    }

    fn http_get(&mut self, url: String) -> Result<Bytes> {
        if url.len() > 4096 || !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(input("expected an explicit HTTP(S) URL of at most 4 KiB"));
        }
        let response = self
            .http
            .get(&url)
            .set("Accept-Encoding", "identity")
            .call()
            .map_err(io::Error::other)?;
        if !(200..300).contains(&response.status()) {
            return Err(invalid_data(
                "HTTP response is not successful; redirects are disabled",
            ));
        }
        let size = response
            .header("content-length")
            .map(str::parse::<u64>)
            .transpose()
            .map_err(invalid_data)?;
        if size.is_some_and(|size| size > MAX_BODY as u64) {
            return Err(invalid_data("HTTP response exceeds 512 KiB"));
        }
        let mut body = Vec::with_capacity(size.unwrap_or(0) as usize);
        response
            .into_reader()
            .take(MAX_BODY as u64 + 1)
            .read_to_end(&mut body)?;
        if body.len() > MAX_BODY {
            return Err(invalid_data("HTTP response exceeds 512 KiB"));
        }
        Ok(Bytes(body))
    }
}

#[cfg(test)]
mod tests;
