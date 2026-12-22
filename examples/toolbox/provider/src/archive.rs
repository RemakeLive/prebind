use std::collections::BTreeSet;
use std::io::Cursor;

use prebind::Result;

use crate::{bad, bounded, parse_error, INPUT};

const ENTRIES: usize = 256;

pub fn tar(bytes: &[u8]) -> Result<Vec<String>> {
    bounded(bytes.len(), INPUT)?;
    let mut archive = tar::Archive::new(Cursor::new(bytes));
    let mut names = Names::default();
    for member in archive.entries_with_seek()?.raw(true) {
        let member = member?;
        let kind = member.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(bad(
                "TAR links and special or extended entries are forbidden",
            ));
        }
        if member.raw_file_position().saturating_add(member.size()) > bytes.len() as u64 {
            return Err(bad("truncated TAR member"));
        }
        names.add(&member.path_bytes(), kind.is_dir())?;
    }
    Ok(names.ordered)
}

pub fn zip(bytes: &[u8]) -> Result<Vec<String>> {
    bounded(bytes.len(), INPUT)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(parse_error)?;
    bounded(archive.len(), ENTRIES)?;
    archive.validate_header_consistency().map_err(parse_error)?;
    let mut names = Names::default();
    for i in 0..archive.len() {
        let member = archive.by_index_raw(i).map_err(parse_error)?;
        let directory = member.is_dir();
        if member.unix_mode().is_some_and(|mode| {
            let kind = mode & 0o170000;
            kind != 0 && kind != if directory { 0o040000 } else { 0o100000 }
        }) {
            return Err(bad("ZIP links and special entries are forbidden"));
        }
        names.add(member.name_raw(), directory)?;
    }
    Ok(names.ordered)
}

#[derive(Default)]
struct Names {
    ordered: Vec<String>,
    known: BTreeSet<String>,
}

impl Names {
    fn add(&mut self, name: &[u8], directory: bool) -> Result<()> {
        bounded(self.ordered.len() + 1, ENTRIES)?;
        bounded(name.len(), 512)?;
        let name = std::str::from_utf8(name).map_err(parse_error)?;
        let path = if directory {
            name.strip_suffix('/').unwrap_or(name)
        } else {
            name
        };
        if path.is_empty()
            || path.contains(['\\', ':'])
            || path.chars().any(char::is_control)
            || path
                .split('/')
                .any(|component| matches!(component, "" | "." | ".."))
        {
            return Err(bad("unsafe archive member name"));
        }
        if !self.known.insert(path.into()) {
            return Err(bad("duplicate archive member name"));
        }
        self.ordered.push(name.into());
        Ok(())
    }
}
