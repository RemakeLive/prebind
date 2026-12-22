#![forbid(unsafe_code)]

mod archive;
mod audio;
pub mod contract;
mod media;
mod services;
#[cfg(test)]
mod tests;
mod watch;

use std::io;

use contract::{FileChange, Services, ServicesService, WatchId};
use prebind::{Bytes, Result};

const MAX_BYTES: usize = 256 * 1024;
const MAX_VALUES: usize = 1024;
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Default)]
struct Adapters {
    watches: watch::Pool,
    audio: audio::Permissions,
}

impl Services for Adapters {
    fn http_local_echo(&mut self, body: Bytes) -> Result<Bytes> {
        bounded(body.len())?;
        services::echo(body.0).map(Bytes)
    }
    fn sqlx_group_totals(&mut self, values: Vec<i32>) -> Result<i64> {
        if values.len() > MAX_VALUES {
            return Err(invalid("at most 1024 SQLite values"));
        }
        services::group_totals(values)
    }
    fn photo_thumbnail(&mut self, data: Bytes, width: u32, height: u32) -> Result<Bytes> {
        bounded(data.len())?;
        media::thumbnail(&data, width, height).map(Bytes)
    }
    fn photo_png_rgba(&mut self, png: Bytes) -> Result<Bytes> {
        media::png_rgba(&png).map(Bytes)
    }
    fn zip_pack(&mut self, name: String, data: Bytes) -> Result<Bytes> {
        bounded(data.len())?;
        archive::pack(&name, &data).map(Bytes)
    }
    fn zip_read(&mut self, data: Bytes, name: String) -> Result<Bytes> {
        bounded(data.len())?;
        archive::read(&data, &name).map(Bytes)
    }
    fn audio_peak(&mut self, wav: Bytes) -> Result<f32> {
        bounded(wav.len())?;
        media::peak(&wav)
    }
    fn notify_roundtrip(&mut self, data: Bytes) -> Result<bool> {
        bounded(data.len())?;
        services::notify_roundtrip(&data)
    }
    fn notify_open(&mut self, alias: String) -> Result<WatchId> {
        self.watches.open(&alias)
    }
    fn notify_poll(&mut self, id: WatchId) -> Result<Option<FileChange>> {
        self.watches.poll(id)
    }
    fn notify_close(&mut self, id: WatchId) -> Result<()> {
        self.watches.close(id)
    }
    fn audio_play_wav(&mut self, wav: Bytes) -> Result<()> {
        self.audio.play(wav.0)
    }
    fn audio_capture_wav(&mut self, milliseconds: u32) -> Result<Bytes> {
        self.audio.capture(milliseconds).map(Bytes)
    }
}

fn bounded(len: usize) -> Result<()> {
    if len > MAX_BYTES {
        return Err(invalid("Services byte limit is 256 KiB"));
    }
    Ok(())
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

fn external(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        error.to_string().chars().take(256).collect::<String>(),
    )
}

fn main() -> Result<()> {
    prebind::serve(ServicesService(Adapters {
        audio: audio::Permissions::from_env(),
        ..Adapters::default()
    }))
}
