use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

use prebind::serde::{Deserialize, Serialize};
use prebind::{Bytes, Result};

#[cfg(feature = "composed")]
use crate::backend::bindings::{ImagePipeline, PreviewOutput};
use crate::backend::{
    self,
    bindings::{Cell, DatabaseId},
    Studio,
};
#[cfg(not(feature = "composed"))]
use crate::backend::{bindings::Image, Catalog};
use crate::fixture;

const MAX_PNG: usize = 512 * 1024;
const PRESET: [Profile; 2] = [
    Profile {
        width: 192,
        height: 144,
    },
    Profile {
        width: 128,
        height: 96,
    },
];

#[derive(Clone)]
pub struct Input {
    pub name: String,
    data: Bytes,
    width: u32,
    height: u32,
}

impl Input {
    pub fn read(path: Option<&Path>) -> Result<Self> {
        let (name, data) = match path {
            Some(path) => {
                let info = fs::metadata(path)?;
                if !info.is_file() || info.len() > MAX_PNG as u64 {
                    return Err(input("expected a PNG file no larger than 512 KiB"));
                }
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| name.len() <= 240 && !name.chars().any(char::is_control))
                    .ok_or_else(|| input("expected a UTF-8 PNG filename of at most 240 bytes"))?;
                let mut bytes = Vec::new();
                File::open(path)?
                    .take(MAX_PNG as u64 + 1)
                    .read_to_end(&mut bytes)?;
                (name.to_owned(), bytes)
            }
            None => (
                "sample.png".into(),
                include_bytes!("../../resources/fixtures/sample.png").to_vec(),
            ),
        };
        let (width, height) = dimensions(&data)?;
        if width * height > 262_144 {
            return Err(input("PNG exceeds 262144 pixels"));
        }
        Ok(Self {
            name,
            data: Bytes(data),
            width,
            height,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub struct Profile {
    pub width: u32,
    pub height: u32,
}

pub fn preset(index: usize) -> Profile {
    PRESET[index % PRESET.len()]
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub struct Metadata {
    pub source: String,
    pub profile: Profile,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(crate = "prebind::serde")]
pub struct Report {
    pub name: String,
    pub input_bytes: usize,
    pub width: u32,
    pub height: u32,
    pub png_bytes: usize,
    pub gzip_bytes: usize,
    pub history_rows: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct History {
    pub id: u64,
    pub name: String,
    pub width: u64,
    pub height: u64,
    pub png: u64,
    pub gzip: u64,
}

pub struct Preview {
    pub report: Report,
    pub png: Bytes,
    pub gzip: Bytes,
    pub history: Vec<History>,
}

pub struct Workspace {
    studio: Studio,
    #[cfg(not(feature = "composed"))]
    catalog: Catalog,
    db: DatabaseId,
    path: String,
}

impl Workspace {
    pub fn open(path: String) -> Result<Self> {
        let mut studio = backend::connect_studio()?;
        #[cfg(not(feature = "composed"))]
        let catalog = backend::connect_catalog()?;
        let db = studio.db_open(path.clone())?;
        studio.db_execute(db.clone(), "CREATE TABLE IF NOT EXISTS studio_history (id INTEGER PRIMARY KEY, name TEXT NOT NULL, width INTEGER NOT NULL, height INTEGER NOT NULL, png INTEGER NOT NULL, gzip INTEGER NOT NULL)".into(), vec![])?;
        Ok(Self {
            studio,
            #[cfg(not(feature = "composed"))]
            catalog,
            db,
            path,
        })
    }

    pub fn process(&mut self, image: &Input, profile: Profile) -> Result<Preview> {
        self.process_blur(image, profile, 0.0)
    }

    pub fn process_blur(&mut self, image: &Input, profile: Profile, blur: f32) -> Result<Preview> {
        if !(16..=384).contains(&profile.width)
            || !(16..=384).contains(&profile.height)
            || !(0.0..=3.0).contains(&blur)
            || (blur * 4.0).fract() != 0.0
        {
            return Err(input("resize must be 16–384 and blur 0–3"));
        }
        let metadata = Metadata {
            source: image.name.clone(),
            profile,
        };
        let json = fixture::fetch(&mut self.studio, &metadata)?;
        let metadata: Metadata = prebind::serde_json::from_slice(&json)?;
        if metadata.source != image.name || metadata.profile != profile {
            return Err(data("unexpected loopback metadata"));
        }
        let request = prebind::serde_json::to_string(&prebind::json!({"paths": [&metadata.source]}))?;
        #[cfg(not(feature = "composed"))]
        let names = self.catalog.json_basenames(request)?;
        #[cfg(feature = "composed")]
        let names = self.studio.json_basenames(request)?;
        #[derive(Deserialize)]
        #[serde(crate = "prebind::serde", deny_unknown_fields)]
        struct Names {
            names: Vec<Option<String>>,
        }
        let names: Names = prebind::serde_json::from_str(&names)?;
        let [Some(name)] = names.names.as_slice() else {
            return Err(data("expected one catalog filename"));
        };
        if name.is_empty() || name.len() > 240 || name.chars().any(char::is_control) {
            return Err(data("invalid catalog filename"));
        }
        let (width, height) = fit(image.width, image.height, profile);
        let (png, gzip) = self.preview(image.data.clone(), width, height, blur)?;
        self.studio.db_execute(
            self.db.clone(),
            "INSERT INTO studio_history (name,width,height,png,gzip) VALUES (?1,?2,?3,?4,?5)"
                .into(),
            vec![
                Cell::Text(name.clone()),
                Cell::Integer(i64::from(width)),
                Cell::Integer(i64::from(height)),
                Cell::Integer(png.len() as i64),
                Cell::Integer(gzip.len() as i64),
            ],
        )?;
        let history = self
            .studio
            .db_query(
                self.db.clone(),
                "SELECT id,name,width,height,png,gzip FROM studio_history ORDER BY id DESC LIMIT 5"
                    .into(),
                vec![],
                5,
            )?
            .into_iter()
            .map(history_row)
            .collect::<Result<Vec<_>>>()?;
        let report = Report {
            name: name.clone(),
            input_bytes: image.data.len(),
            width,
            height,
            png_bytes: png.len(),
            gzip_bytes: gzip.len(),
            history_rows: self.count()?,
        };
        Ok(Preview {
            report,
            png,
            gzip,
            history,
        })
    }

    pub fn count(&mut self) -> Result<u64> {
        history_count(&mut self.studio, &self.db)
    }

    pub fn history(&mut self, filter: String) -> Result<Vec<History>> {
        self.studio.db_query(
            self.db.clone(),
            "SELECT id,name,width,height,png,gzip FROM studio_history WHERE instr(lower(name),lower(?1)) > 0 OR ?1='' ORDER BY id DESC LIMIT 32".into(),
            vec![Cell::Text(filter)], 32,
        )?.into_iter().map(history_row).collect()
    }

    pub fn http(&mut self, metadata: &Metadata) -> Result<(String, String)> {
        let (url, body) = fixture::fetch_details(&mut self.studio, metadata)?;
        let parsed: Metadata = prebind::serde_json::from_slice(&body)?;
        if parsed != *metadata {
            return Err(data("unexpected loopback metadata"));
        }
        Ok((url, prebind::serde_json::to_string_pretty(&parsed)?))
    }

    pub fn inspect(&mut self) -> Vec<backend::ProviderStatus> {
        vec![
            #[cfg(not(feature = "direct"))]
            backend::status(self.studio.runtime_mut()),
            #[cfg(feature = "direct")]
            backend::direct_status(backend::bindings::StudioClient::contract()),
            #[cfg(not(any(feature = "direct", feature = "composed")))]
            backend::status(self.catalog.runtime_mut()),
            #[cfg(all(feature = "direct", not(feature = "composed")))]
            backend::direct_status(prebind_catalog::CatalogClient::contract()),
        ]
    }

    pub fn observe(&mut self) {
        #[cfg(not(feature = "direct"))]
        self.studio.runtime_mut().observe();
        #[cfg(not(any(feature = "direct", feature = "composed")))]
        self.catalog.runtime_mut().observe();
    }

    pub fn reconnect(&mut self, name: &str) -> Result<()> {
        match name {
            #[cfg(not(any(feature = "direct", feature = "composed")))]
            "catalog" => {
                let mut next = backend::connect_catalog()?;
                next.runtime_mut().observe();
                self.catalog = next;
                Ok(())
            }
            #[cfg(not(feature = "direct"))]
            "studio" if self.can_reconnect_studio() => {
                let mut next = backend::connect_studio()?;
                next.runtime_mut().observe();
                let db = next.db_open(self.path.clone())?;
                let count = history_count(&mut next, &db)?;
                if self.count().is_ok_and(|old| old != count) {
                    return Err(data("reconnected SQLite history differs"));
                }
                let _ = self.studio.db_close(self.db.clone());
                self.studio = next;
                self.db = db;
                Ok(())
            }
            _ => Err(input(
                "no safe reconnect for this session; Studio needs a persistent --db",
            )),
        }
    }

    pub fn can_reconnect_studio(&self) -> bool {
        !cfg!(feature = "direct") && self.path != ":memory:" && !self.path.is_empty()
    }

    #[cfg(feature = "composed")]
    fn preview(
        &mut self,
        input: Bytes,
        width: u32,
        height: u32,
        blur: f32,
    ) -> Result<(Bytes, Bytes)> {
        let pipeline = ImagePipeline::load(input).resize(width, height);
        let pipeline = if blur > 0.0 {
            pipeline.blur(blur)
        } else {
            pipeline
        };
        let PreviewOutput { png, gzip } = pipeline.execute(&mut self.studio)?;
        check_dimensions(&png, width, height)?;
        Ok((png, gzip))
    }

    #[cfg(not(feature = "composed"))]
    fn preview(
        &mut self,
        input: Bytes,
        width: u32,
        height: u32,
        blur: f32,
    ) -> Result<(Bytes, Bytes)> {
        let mut handle = Image::load(&mut self.studio, input)?;
        handle.resize(width, height)?;
        if blur > 0.0 {
            handle.blur(blur)?;
        }
        let png = handle.encode()?;
        handle.close()?;
        check_dimensions(&png, width, height)?;
        let gzip = self.catalog.gzip(png.clone())?;
        let decompressed = self.catalog.gunzip(
            gzip.clone(),
            png.len()
                .try_into()
                .map_err(|_| data("PNG exceeds catalog limit"))?,
        )?;
        if decompressed != png {
            return Err(data("gzip round trip did not preserve the PNG"));
        }
        Ok((png, gzip))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = self.studio.db_close(self.db.clone());
    }
}

fn history_count(studio: &mut Studio, db: &DatabaseId) -> Result<u64> {
    let rows = studio.db_query(
        db.clone(),
        "SELECT count(*) FROM studio_history".into(),
        vec![],
        1,
    )?;
    match rows.as_slice() {
        [row] => match row.as_slice() {
            [Cell::Integer(count)] => positive(*count),
            _ => Err(data("invalid SQLite count")),
        },
        _ => Err(data("missing SQLite count")),
    }
}

fn fit(w: u32, h: u32, profile: Profile) -> (u32, u32) {
    if profile.width * h <= profile.height * w {
        (profile.width, (profile.width * h / w).max(1))
    } else {
        ((profile.height * w / h).max(1), profile.height)
    }
}

fn dimensions(bytes: &[u8]) -> Result<(u32, u32)> {
    if bytes.len() > MAX_PNG || bytes.get(..16) != Some(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR") {
        return Err(input("expected a bounded PNG with an IHDR header"));
    }
    let word = |offset| {
        bytes
            .get(offset..offset + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_be_bytes)
            .filter(|size| (1..=1024).contains(size))
            .ok_or_else(|| input("invalid PNG dimensions"))
    };
    Ok((word(16)?, word(20)?))
}

fn check_dimensions(png: &Bytes, width: u32, height: u32) -> Result<()> {
    if dimensions(png)? != (width, height) {
        return Err(data("engine returned incorrect preview dimensions"));
    }
    Ok(())
}

fn history_row(row: Vec<Cell>) -> Result<History> {
    match row.as_slice() {
        [Cell::Integer(id), Cell::Text(name), Cell::Integer(w), Cell::Integer(h), Cell::Integer(png), Cell::Integer(gzip)] =>
        {
            if name.len() > 240 || name.chars().any(char::is_control) {
                return Err(data("invalid SQLite history filename"));
            }
            Ok(History {
                id: positive(*id)?,
                name: name.clone(),
                width: positive(*w)?,
                height: positive(*h)?,
                png: positive(*png)?,
                gzip: positive(*gzip)?,
            })
        }
        _ => Err(data("invalid typed SQLite history row")),
    }
}

pub fn export(path: &Path, gzip: &Bytes) -> Result<()> {
    if path.extension().is_none_or(|ext| ext != "gz") {
        return Err(input("export path must end in .gz"));
    }
    let mut file = OpenOptions::new().create_new(true).write(true).open(path)?;
    file.write_all(gzip.as_ref())?;
    file.sync_all()
}

fn positive(n: i64) -> Result<u64> {
    n.try_into()
        .map_err(|_| data("negative SQLite history value"))
}

pub fn input(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn data(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_are_bounded_and_fit_preserves_proportions() -> Result<()> {
        let png = Input::read(None)?;
        assert_eq!((png.width, png.height), (32, 24));
        assert_eq!(fit(png.width, png.height, preset(0)), (192, 144));
        assert_eq!(fit(10, 4096, preset(1)), (1, 96));
        assert!(dimensions(&png.data[..20]).is_err());
        assert!(dimensions(&[0; 24]).is_err());
        Ok(())
    }
}
