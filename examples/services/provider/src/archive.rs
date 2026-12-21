use std::io::{self, Cursor, Read, Write};

use zip::{
    read::{ArchiveOffset, Config},
    write::SimpleFileOptions,
    CompressionMethod, ZipArchive, ZipWriter,
};

use crate::{bounded, external, invalid, MAX_BYTES};

fn filename(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 64
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(invalid("expected a single safe ASCII ZIP filename"));
    }
    Ok(())
}

pub fn pack(name: &str, data: &[u8]) -> io::Result<Vec<u8>> {
    filename(name)?;
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    archive
        .start_file(
            name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )
        .map_err(external)?;
    archive.write_all(data)?;
    let data = archive.finish().map_err(external)?.into_inner();
    bounded(data.len())?;
    Ok(data)
}

pub fn read(data: &[u8], name: &str) -> io::Result<Vec<u8>> {
    filename(name)?;
    let end = data
        .len()
        .checked_sub(22)
        .ok_or_else(|| invalid("missing ZIP directory"))?;
    let footer = &data[end..];
    if !data.starts_with(b"PK\x03\x04")
        || !footer.starts_with(b"PK\x05\x06")
        || footer[4..12] != [0, 0, 0, 0, 1, 0, 1, 0]
        || footer[20..22] != [0, 0]
    {
        return Err(invalid(
            "expected one ZIP32 entry without an archive comment",
        ));
    }
    let directory_size = u32::from_le_bytes(footer[12..16].try_into().expect("ZIP directory size"));
    let directory_start =
        u32::from_le_bytes(footer[16..20].try_into().expect("ZIP directory start"));
    if u64::from(directory_start) + u64::from(directory_size) != end as u64 {
        return Err(invalid("ZIP directory exceeds the archive"));
    }
    let config = Config {
        archive_offset: ArchiveOffset::Known(0),
    };
    let mut archive = ZipArchive::with_config(config, Cursor::new(data)).map_err(external)?;
    if archive.len() != 1 || archive.has_duplicate_names() {
        return Err(invalid("ZIP must contain exactly one entry"));
    }
    let entry = archive.by_index(0).map_err(external)?;
    if entry.name_raw() != name.as_bytes()
        || !entry.is_file()
        || entry.encrypted()
        || entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 != 0o100000)
        || entry.compression() != CompressionMethod::Stored
        || entry.compressed_size() != entry.size()
        || entry.size() > MAX_BYTES as u64
        || entry.header_start() != 0
        || entry
            .data_start()
            .and_then(|start| start.checked_add(entry.compressed_size()))
            != Some(u64::from(directory_start))
    {
        return Err(invalid(
            "expected one bounded, stored regular ZIP entry with the selected name",
        ));
    }
    let size = entry.size() as usize;
    let mut bytes = Vec::with_capacity(size);
    entry.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() != size {
        return Err(invalid(
            "ZIP decompressed length differs from its declared size",
        ));
    }
    Ok(bytes)
}
