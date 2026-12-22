use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use prebind::distribution::{hash, valid_pin, TARGET};

use super::{Candidate, Spec};
use crate::{build, cache, install, invalid};

const FORMAT: &str = "modules-v1";
const MAX_INDEX: usize = 130;
const MAX_ENTRIES: usize = 64;

pub(super) struct Persistent {
    root: PathBuf,
}

impl Persistent {
    pub(super) fn open(spec: &Spec) -> io::Result<Self> {
        let root = cache::cache_root()?;
        if root.starts_with(&spec.root) {
            return Err(invalid(
                "persistent module cache must be outside the watched project",
            ));
        }
        let root = cache::absolute_tree(&root, true)?;
        if root.starts_with(&spec.root) {
            return Err(invalid(
                "persistent module cache must be outside the watched project",
            ));
        }
        cache::check_private(&root)?;
        let workspace = hash(spec.workspace.as_os_str().as_encoded_bytes());
        let path = Path::new(FORMAT).join(TARGET).join(workspace);
        let root = install::private_tree(&root, &path)?;
        Ok(Self { root })
    }

    pub(super) fn get(
        &self,
        staging: &Path,
        key: &str,
        bin: &str,
    ) -> io::Result<Option<Candidate>> {
        let _lock = cache::lock(&self.root.join(".lock"))?;
        self.entry(key, bin)?
            .map(|(path, pin)| Candidate::copy(staging, &path, pin))
            .transpose()
    }

    fn entry(&self, key: &str, bin: &str) -> io::Result<Option<(PathBuf, String)>> {
        if !valid_pin(key) || !build::label(bin) {
            return Err(invalid("invalid module cache key or binary"));
        }
        let entry = self.root.join(key);
        if !cache::exists(&entry)? {
            return Ok(None);
        }
        cache::check_private(&entry)?;
        let index = cache::read_bounded(&entry.join("index"), MAX_INDEX)?;
        let text =
            std::str::from_utf8(&index).map_err(|_| invalid("invalid module cache index"))?;
        let (saved, pin) = text
            .strip_suffix('\n')
            .and_then(|line| line.split_once(' '))
            .filter(|(saved, pin)| {
                *saved == key && valid_pin(pin) && *pin == pin.to_ascii_lowercase()
            })
            .ok_or_else(|| invalid("invalid module cache index"))?;
        debug_assert_eq!(saved, key);
        let pin_dir = entry.join(pin);
        cache::check_private(&pin_dir)?;
        let path = cache::verify_executable(&pin_dir.join(filename(bin)), pin)?;
        Ok(Some((path, pin.into())))
    }

    pub(super) fn put(&self, key: &str, bin: &str, candidate: &Candidate) -> io::Result<()> {
        let _lock = cache::lock(&self.root.join(".lock"))?;
        if self.entry(key, bin)?.is_some() {
            return Ok(());
        }
        let count = fs::read_dir(&self.root)?
            .take(MAX_ENTRIES + 2)
            .collect::<io::Result<Vec<_>>>()?
            .len();
        if count > MAX_ENTRIES {
            return Err(invalid(
                "persistent module cache limit reached (64 entries per workspace)",
            ));
        }
        cache::verify_executable(&candidate.path, &candidate.pin)?;
        let temp = cache::private_temp(&self.root, ".stage-")?;
        let binary =
            install::private_tree(temp.path(), Path::new(&candidate.pin))?.join(filename(bin));
        build::copy_pinned(&candidate.path, &binary, &candidate.pin)?;
        install::write_immutable(
            &temp.path().join("index"),
            format!("{key} {}\n", candidate.pin).as_bytes(),
        )?;
        fs::rename(temp.path(), self.root.join(key))
    }
}

fn filename(bin: &str) -> String {
    format!("{bin}{}", std::env::consts::EXE_SUFFIX)
}
