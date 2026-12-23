//! Provider bundle manifests: a pinned companion inventory for providers
//! whose runtime dependencies (shared libraries such as `libwebgpu_dawn`)
//! must travel next to the executable and be verified with it.
//!
//! The format is deliberately trivial — canonical lines, no quoting, no
//! nested paths — so a mismatch is never a parsing ambiguity:
//!
//! ```text
//! prebind-provider-bundle-v1\n
//! <target triple>\n
//! <lowercase hex sha256 of the provider executable>\n
//! <lowercase hex sha256><one space><companion file name>\n   (1..=32 lines)
//! ```
//!
//! Companion lines are sorted strictly ascending by ASCII-folded name, so
//! byte-identical inputs are the only valid encoding of a given inventory.
//!
//! Verification assumes the staged tree is private to its owner (the
//! installed `.prebind` artifact directories are owner-only); no hostile
//! same-user concurrent mutation is defended against. All cryptography is
//! the crate's existing SHA-256 pinning, nothing custom.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use crate::{digest, hash_bytes};

pub const FILE_NAME: &str = "provider.bundle";
pub const MAX_MANIFEST: usize = 16 * 1024;
/// Largest single companion file accepted in a bundle.
pub const MAX_COMPANION_BYTES: usize = 256 * 1024 * 1024;

const HEADER: &str = "prebind-provider-bundle-v1";
const MAX_COMPANIONS: usize = 32;
const MAX_NAME: usize = 128;
const MAX_TARGET: usize = 128;
const DOS_STEMS: [&str; 24] = [
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    target: String,
    executable_sha256: String,
    companions: Vec<Companion>,
    manifest_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Companion {
    name: String,
    sha256: String,
}

impl Companion {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn is_hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_companion_name(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_NAME {
        return false;
    }
    if !name
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
    {
        return false;
    }
    if name.ends_with('.') {
        return false;
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return false;
    }
    // Windows resolves DOS device names with any extension and in any ASCII
    // case, so `con`, `CON` and `con.txt` are all unusable file names there.
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if DOS_STEMS.contains(&stem.as_str()) {
        return false;
    }
    // The manifest itself can never be a companion.
    if name.eq_ignore_ascii_case(FILE_NAME) {
        return false;
    }
    true
}

fn valid_target(target: &str) -> bool {
    !target.is_empty()
        && target.len() <= MAX_TARGET
        && target
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// True for symlinks on every platform and for any Windows reparse point
/// (junctions and symlink-shaped reparse tags included).
fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Read a bundle manifest file against its expected pin: the file must be a
/// regular non-symlink file no larger than the manifest cap whose raw sha256
/// is exactly `expected_pin`. Returns the verified bytes unchanged.
fn verified_manifest(path: &Path, expected_pin: &str) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || is_link_or_reparse(&metadata) {
        return Err(invalid(format!(
            "bundle manifest must be a regular, non-symlink file: {}",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((MAX_MANIFEST + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_MANIFEST {
        return Err(invalid("bundle manifest exceeds the size limit"));
    }
    if hash_bytes(&bytes) != expected_pin {
        return Err(invalid(format!(
            "bundle manifest pin mismatch for {}",
            path.display()
        )));
    }
    Ok(bytes)
}

impl Bundle {
    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn executable_sha256(&self) -> &str {
        &self.executable_sha256
    }

    pub fn companions(&self) -> &[Companion] {
        &self.companions
    }

    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_MANIFEST {
            return Err(invalid("bundle manifest exceeds the size limit"));
        }
        let text = std::str::from_utf8(bytes)
            .map_err(|_| invalid("bundle manifest is not valid UTF-8"))?;
        if !text.ends_with('\n') {
            return Err(invalid("bundle manifest must end with a newline"));
        }
        if text.bytes().any(|byte| byte == b'\r') {
            return Err(invalid("bundle manifest must use LF line endings"));
        }
        // The trailing newline is stripped before splitting, so any empty
        // line inside the manifest fails the companion shape check rather
        // than being silently tolerated — the canonical form has none.
        let body = &text[..text.len() - 1];
        let mut lines = body.split('\n');
        if lines.next() != Some(HEADER) {
            return Err(invalid("bundle manifest header mismatch"));
        }
        let target = lines
            .next()
            .ok_or_else(|| invalid("bundle manifest is missing the target line"))?;
        if !valid_target(target) {
            return Err(invalid(format!("invalid bundle target `{target}`")));
        }
        let executable_sha256 = lines
            .next()
            .ok_or_else(|| invalid("bundle manifest is missing the executable pin"))?;
        if !is_hex_sha256(executable_sha256) {
            return Err(invalid("bundle executable pin is not lowercase sha256 hex"));
        }
        let mut companions = Vec::new();
        let mut previous: Option<String> = None;
        for line in lines {
            if companions.len() >= MAX_COMPANIONS {
                return Err(invalid("bundle declares too many companions"));
            }
            let (sha256, name) = line
                .split_once(' ')
                .ok_or_else(|| invalid("companion line must be `<sha256> <name>`"))?;
            if !is_hex_sha256(sha256) {
                return Err(invalid("companion pin is not lowercase sha256 hex"));
            }
            if name.contains(' ') {
                return Err(invalid("companion name must not contain spaces"));
            }
            if !valid_companion_name(name) {
                return Err(invalid(format!("invalid companion name `{name}`")));
            }
            let folded = name.to_ascii_lowercase();
            if let Some(previous) = previous.as_deref() {
                // Strict ascending order by ASCII-folded name is part of the
                // canonical form; equality here covers exact duplicates and
                // case aliases in one comparison.
                if folded.as_str() <= previous {
                    return Err(invalid(
                        "companion names must be sorted strictly by ASCII-folded name",
                    ));
                }
            }
            previous = Some(folded);
            companions.push(Companion {
                name: name.to_owned(),
                sha256: sha256.to_owned(),
            });
        }
        if companions.is_empty() {
            return Err(invalid("bundle declares no companions"));
        }
        Ok(Self {
            target: target.to_owned(),
            executable_sha256: executable_sha256.to_owned(),
            companions,
            manifest_sha256: hash_bytes(bytes),
        })
    }

    /// Read and verify a bundle manifest against its expected pin: the file
    /// must be a regular non-symlink file whose raw sha256 is `expected_pin`,
    /// and the parsed manifest is built from exactly the verified bytes.
    pub fn load(path: &Path, expected_pin: &str) -> io::Result<Self> {
        Self::parse(&verified_manifest(path, expected_pin)?)
    }

    /// Verify the staged directory containing `executable` matches this
    /// bundle precisely: exactly the executable, the manifest and the
    /// declared companions, each a regular non-symlink file whose digest
    /// matches. Intended for installed staged trees, not source checkouts.
    pub fn verify_directory(&self, executable: &Path) -> io::Result<()> {
        let directory = executable.parent().ok_or_else(|| {
            invalid(format!(
                "provider executable has no parent directory: {}",
                executable.display()
            ))
        })?;
        let executable_name = executable
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| invalid("provider executable name is not valid UTF-8"))?;
        if executable_name.eq_ignore_ascii_case(FILE_NAME) {
            return Err(invalid(
                "provider executable must not share the manifest name",
            ));
        }
        // Membership is exact and case-sensitive even on Windows: staged
        // trees are produced by the installer itself, so a case-drifting
        // entry is corruption rather than a platform quirk to tolerate.
        let mut expected: Vec<String> = vec![executable_name.to_owned(), FILE_NAME.to_owned()];
        for companion in self.companions() {
            if companion.name().eq_ignore_ascii_case(executable_name) {
                return Err(invalid(
                    "companion collides with the executable name case-insensitively",
                ));
            }
            expected.push(companion.name().to_owned());
        }
        expected.sort();

        let mut found: Vec<String> = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| invalid("staged entry name is not valid UTF-8"))?;
            found.push(name);
        }
        found.sort();
        if found != expected {
            return Err(invalid(format!(
                "staged directory entries do not match the bundle: expected {expected:?}, found {found:?}"
            )));
        }

        let verify_one = |path: &Path, pin: &str, what: &str| -> io::Result<()> {
            let metadata = fs::symlink_metadata(path)?;
            if is_link_or_reparse(&metadata) {
                return Err(invalid(format!(
                    "{what} must not be a link: {}",
                    path.display()
                )));
            }
            if !metadata.is_file() {
                return Err(invalid(format!(
                    "{what} must be a regular file: {}",
                    path.display()
                )));
            }
            let actual =
                digest(path).map_err(|error| invalid(format!("{what} is unreadable: {error}")))?;
            if actual != pin {
                return Err(invalid(format!(
                    "{what} digest mismatch: {}",
                    path.display()
                )));
            }
            Ok(())
        };

        // The manifest adjacent to the executable is re-verified against the
        // pin captured when this bundle was parsed: a staged manifest that
        // drifted since can never authorize a different inventory.
        verified_manifest(&directory.join(FILE_NAME), &self.manifest_sha256)?;
        verify_one(executable, self.executable_sha256(), "provider executable")?;
        for companion in self.companions() {
            let path = directory.join(companion.name());
            if fs::symlink_metadata(&path)
                .map(|metadata| metadata.len())
                .unwrap_or(u64::MAX)
                > MAX_COMPANION_BYTES as u64
            {
                return Err(invalid(format!(
                    "companion exceeds the size limit: {}",
                    path.display()
                )));
            }
            verify_one(&path, companion.sha256(), "companion")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "prebind-bundle-{name}-{}-{nanos}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::AcqRel)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn join(&self, path: &str) -> PathBuf {
            self.0.join(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn manifest(target: &str, exe_pin: &str, companions: &[(&str, &str)]) -> Vec<u8> {
        let mut out = format!("{HEADER}\n{target}\n{exe_pin}\n");
        for (pin, name) in companions {
            out.push_str(&format!("{pin} {name}\n"));
        }
        out.into_bytes()
    }

    fn pin(byte: u8) -> String {
        format!("{:064x}", byte).replace('0', "a")
    }

    fn canonical() -> Vec<u8> {
        manifest(
            "x86_64-unknown-linux-gnu",
            &pin(1),
            &[(&pin(2), "libwebgpu_dawn.so"), (&pin(3), "onnxruntime.dll")],
        )
    }

    #[test]
    fn parses_canonical_manifest() {
        let bundle = Bundle::parse(&canonical()).unwrap();
        assert_eq!(bundle.target(), "x86_64-unknown-linux-gnu");
        assert_eq!(bundle.executable_sha256(), pin(1));
        assert_eq!(bundle.companions().len(), 2);
        assert_eq!(bundle.companions()[0].name(), "libwebgpu_dawn.so");
        assert_eq!(bundle.companions()[1].sha256(), pin(3));
    }

    #[test]
    fn rejects_unsorted_and_case_aliased_companions() {
        // Strictly ascending folded order violated.
        let unsorted = manifest(
            "linux",
            &pin(1),
            &[(&pin(2), "zlib.so"), (&pin(3), "alpha.so")],
        );
        assert!(Bundle::parse(&unsorted).is_err());
        // Case aliases fold to the same ordering key.
        let aliased = manifest(
            "linux",
            &pin(1),
            &[(&pin(2), "Dawn.so"), (&pin(3), "dawn.so")],
        );
        assert!(Bundle::parse(&aliased).is_err());
        // Exact duplicates likewise.
        let dup = manifest(
            "linux",
            &pin(1),
            &[(&pin(2), "dawn.so"), (&pin(3), "dawn.so")],
        );
        assert!(Bundle::parse(&dup).is_err());
    }

    #[test]
    fn rejects_traversal_dos_and_manifest_names() {
        for name in [
            "../evil.so",
            "sub/dir.so",
            "con",
            "CON.txt",
            "lpt1",
            "com9.dll",
            "CoM0.dll",
            "lpt0.dll",
            "aux",
            FILE_NAME,
            "Provider.BUNDLE",
            ".hidden",
            "trailing.",
            "has space.so",
        ] {
            let bytes = manifest("linux", &pin(1), &[(&pin(2), name)]);
            assert!(
                Bundle::parse(&bytes).is_err(),
                "name `{name}` must be rejected"
            );
        }
    }

    #[test]
    fn rejects_bad_hash_crlf_and_missing_final_newline() {
        let upper = manifest("linux", &"A".repeat(64), &[(&pin(2), "dawn.so")]);
        assert!(Bundle::parse(&upper).is_err());
        let short = manifest("linux", &pin(1)[..32], &[(&pin(2), "dawn.so")]);
        assert!(Bundle::parse(&short).is_err());
        let crlf = String::from_utf8(canonical())
            .unwrap()
            .replace('\n', "\r\n");
        assert!(Bundle::parse(crlf.as_bytes()).is_err());
        let mut truncated = canonical();
        truncated.pop();
        assert!(Bundle::parse(&truncated).is_err());
        // Uppercase companion pins are not the canonical form either.
        let upper_companion = manifest("linux", &pin(1), &[(&"B".repeat(64), "dawn.so")]);
        assert!(Bundle::parse(&upper_companion).is_err());
    }

    #[test]
    fn rejects_companion_count_outside_bounds() {
        let none = format!("{HEADER}\nlinux\n{}\n", pin(1));
        assert!(Bundle::parse(none.as_bytes()).is_err());
        let mut lines = format!("{HEADER}\nlinux\n{}\n", pin(1));
        for index in 0..33 {
            lines.push_str(&format!("{} c{index:03}.so\n", pin(2)));
        }
        assert!(Bundle::parse(lines.as_bytes()).is_err());
    }

    /// Stage a valid tree: executable, manifest and two companions, all
    /// digests consistent with the manifest content.
    fn staged_tree(name: &str) -> (Scratch, PathBuf, Bundle, String) {
        let scratch = Scratch::new(name);
        let directory = scratch.join("artifact");
        fs::create_dir_all(&directory).unwrap();
        let executable = directory.join("provider");
        fs::write(&executable, b"provider-binary").unwrap();
        let lib_a = directory.join("libalpha.so");
        let lib_b = directory.join("libbeta.so");
        fs::write(&lib_a, b"alpha").unwrap();
        fs::write(&lib_b, b"beta").unwrap();
        let exe_pin = hash_bytes(b"provider-binary");
        let alpha_pin = hash_bytes(b"alpha");
        let beta_pin = hash_bytes(b"beta");
        let bytes = manifest(
            "x86_64-unknown-linux-gnu",
            &exe_pin,
            &[(&alpha_pin, "libalpha.so"), (&beta_pin, "libbeta.so")],
        );
        let manifest_pin = hash_bytes(&bytes);
        fs::write(directory.join(FILE_NAME), &bytes).unwrap();
        let bundle = Bundle::parse(&bytes).unwrap();
        (scratch, executable, bundle, manifest_pin)
    }

    #[test]
    fn load_verifies_the_manifest_pin_and_verify_directory_accepts_valid_tree() {
        let (scratch, executable, bundle, manifest_pin) = staged_tree("valid");
        let manifest_path = executable.parent().unwrap().join(FILE_NAME);
        // A wrong pin is rejected before parsing.
        assert!(Bundle::load(&manifest_path, &hash_bytes(b"wrong")).is_err());
        let loaded = Bundle::load(&manifest_path, &manifest_pin).unwrap();
        assert_eq!(loaded, bundle);
        loaded.verify_directory(&executable).unwrap();
        drop(scratch);
    }

    #[test]
    fn verify_directory_rejects_altered_adjacent_manifest() {
        let (_scratch, executable, bundle, _pin) = staged_tree("altered-manifest");
        let manifest_path = executable.parent().unwrap().join(FILE_NAME);
        // Same name and within the size cap, so only the pin verification
        // can catch the drift.
        let len = fs::metadata(&manifest_path).unwrap().len() as usize;
        fs::write(&manifest_path, vec![b'x'; len]).unwrap();
        let error = bundle.verify_directory(&executable).unwrap_err();
        assert!(error.to_string().contains("pin mismatch"), "{error}");
    }

    #[test]
    fn verify_directory_rejects_a_directory_at_the_manifest_name() {
        let (_scratch, executable, bundle, _pin) = staged_tree("manifest-dir");
        let manifest_path = executable.parent().unwrap().join(FILE_NAME);
        fs::remove_file(&manifest_path).unwrap();
        fs::create_dir(&manifest_path).unwrap();
        let error = bundle.verify_directory(&executable).unwrap_err();
        assert!(
            error.to_string().contains("regular, non-symlink"),
            "{error}"
        );
    }

    #[test]
    fn verify_directory_rejects_mutated_companion() {
        let (_scratch, executable, bundle, _pin) = staged_tree("mutated");
        let companion = executable.parent().unwrap().join("libalpha.so");
        fs::write(&companion, b"tampered").unwrap();
        let error = bundle.verify_directory(&executable).unwrap_err();
        assert!(error.to_string().contains("digest mismatch"), "{error}");
    }

    #[test]
    fn verify_directory_rejects_extra_and_missing_entries() {
        let (_scratch, executable, bundle, _pin) = staged_tree("extra");
        fs::write(executable.parent().unwrap().join("unexpected.so"), b"extra").unwrap();
        assert!(bundle.verify_directory(&executable).is_err());

        let (_scratch, executable, bundle, _pin) = staged_tree("missing");
        fs::remove_file(executable.parent().unwrap().join("libbeta.so")).unwrap();
        assert!(bundle.verify_directory(&executable).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn verify_directory_rejects_case_drifted_companion_name() {
        // Directory membership is exact and case-sensitive: a companion
        // staged under a different case is corruption, not portability.
        let (_scratch, executable, bundle, _pin) = staged_tree("case-drift");
        let directory = executable.parent().unwrap().to_path_buf();
        fs::rename(directory.join("libalpha.so"), directory.join("LibAlpha.so")).unwrap();
        assert!(bundle.verify_directory(&executable).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn verify_directory_rejects_symlinked_companion() {
        use std::os::unix::fs::symlink;
        let (_scratch, executable, bundle, _pin) = staged_tree("symlink");
        let companion = executable.parent().unwrap().join("libalpha.so");
        let bytes = fs::read(&companion).unwrap();
        fs::remove_file(&companion).unwrap();
        let outside = executable.parent().unwrap().join("..").join("outside.so");
        fs::write(&outside, &bytes).unwrap();
        symlink(&outside, &companion).unwrap();
        // The symlink replaces the companion while the outside file keeps the
        // entry count off as well; either way verification must fail.
        assert!(bundle.verify_directory(&executable).is_err());
    }

    #[test]
    fn load_rejects_symlinked_manifest() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let (_scratch, executable, _bundle, manifest_pin) = staged_tree("manifest-link");
            let manifest_path = executable.parent().unwrap().join(FILE_NAME);
            let copy = executable.parent().unwrap().join("copy.bundle");
            fs::copy(&manifest_path, &copy).unwrap();
            let link = executable.parent().unwrap().join("link.bundle");
            symlink(&copy, &link).unwrap();
            assert!(Bundle::load(&link, &manifest_pin).is_err());
        }
    }
}
