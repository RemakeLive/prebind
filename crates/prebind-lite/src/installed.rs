use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::{digest, invalid, Result};

const MAX_LOCK: u64 = 128 * 1024;
#[cfg(any(target_os = "linux", windows))]
const MAX_DEV_DESCRIPTOR: usize = 4096;
#[cfg(any(target_os = "linux", windows))]
const MAX_DEV_LEASES: usize = 8;

pub fn installed_provider(
    dev_root: Option<&str>,
    relative: &str,
    lock_pin: &str,
) -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let parent = executable
        .parent()
        .ok_or_else(|| invalid("executable has no parent"))?;
    let managed = match fs::symlink_metadata(parent.join(".prebind")) {
        Ok(_) => parent.join(".prebind"),
        Err(error) if error.kind() == ErrorKind::NotFound => dev_root
            .map(|root| Path::new(root).join(".prebind"))
            .ok_or_else(|| {
                invalid("packaged Prebind app requires .prebind beside the executable")
            })?,
        Err(error) => return Err(error),
    };
    let lock = asset(&managed, Path::new("prebind.lock"))?;
    if fs::metadata(&lock)?.len() > MAX_LOCK || digest(&lock)? != lock_pin {
        return Err(invalid(
            "installed Prebind lock does not match compiled generation",
        ));
    }
    asset(&managed, Path::new(relative))
}

/// Resolve an installed bundled provider: everything `installed_provider`
/// verifies, plus the pinned `provider.bundle` manifest beside the
/// executable, its declared target and executable pins, and the exact
/// companion inventory of the staged directory.
pub fn installed_bundled_provider(
    dev_root: Option<&str>,
    relative: &str,
    lock_pin: &str,
    bundle_pin: &str,
    target: &str,
    executable_pin: &str,
) -> Result<PathBuf> {
    let path = installed_provider(dev_root, relative, lock_pin)?;
    let directory = path
        .parent()
        .ok_or_else(|| invalid("installed provider has no parent directory"))?;
    let bundle = crate::provider_bundle::Bundle::load(
        &directory.join(crate::provider_bundle::FILE_NAME),
        bundle_pin,
    )?;
    if bundle.target() != target || bundle.executable_sha256() != executable_pin {
        return Err(invalid(
            "installed provider bundle does not match compiled target or executable pin",
        ));
    }
    bundle.verify_directory(&path)?;
    Ok(path)
}

#[cfg(any(target_os = "linux", windows))]
struct Lease {
    endpoint: String,
    token: String,
    relative: String,
    pin: String,
    lock: String,
}

#[cfg(any(target_os = "linux", windows))]
impl Lease {
    fn read() -> Result<Vec<Self>> {
        use std::io::Read as _;
        let mut text = String::new();
        std::io::stdin()
            .lock()
            .take(MAX_DEV_DESCRIPTOR as u64 + 1)
            .read_to_string(&mut text)?;
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Vec<Self>> {
        if text.len() > MAX_DEV_DESCRIPTOR || !text.ends_with('\n') {
            return Err(invalid("invalid dev lease descriptor"));
        }
        let fields: Vec<_> = text.split_terminator('\n').collect();
        let (records, remainder) = fields.as_chunks::<6>();
        if !(1..=MAX_DEV_LEASES).contains(&records.len()) || !remainder.is_empty() {
            return Err(invalid("invalid dev lease descriptor"));
        }
        let hex =
            |value: &str| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit());
        let mut leases: Vec<Self> = Vec::with_capacity(records.len());
        for record in records {
            let ["prebind-dev-v1", endpoint, token, relative, pin, lock] = record else {
                return Err(invalid("invalid dev lease descriptor"));
            };
            if !endpoint.strip_prefix("prebind-dev-").is_some_and(hex)
                || !hex(token)
                || !hex(pin)
                || !hex(lock)
                || !lease_path(relative, pin)
                || leases.iter().any(|lease| {
                    lease.lock != *lock
                        || lease.endpoint.eq_ignore_ascii_case(endpoint)
                        || lease.token.eq_ignore_ascii_case(token)
                        || lease.relative.eq_ignore_ascii_case(relative)
                })
            {
                return Err(invalid("invalid dev lease descriptor"));
            }
            leases.push(Self {
                endpoint: (*endpoint).into(),
                token: (*token).into(),
                relative: (*relative).into(),
                pin: (*pin).into(),
                lock: (*lock).into(),
            });
        }
        Ok(leases)
    }

    fn connect(&self) -> Result<crate::Runtime> {
        use std::io::Write as _;
        use std::time::Duration;
        let timeout = Duration::from_secs(5);
        #[cfg(target_os = "linux")]
        let mut stream = {
            use std::os::linux::net::SocketAddrExt;
            use std::os::unix::net::{SocketAddr, UnixStream};
            let stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(
                self.endpoint.as_bytes(),
            )?)?;
            stream.set_write_timeout(Some(timeout))?;
            stream
        };
        #[cfg(windows)]
        let mut stream = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!(r"\\.\pipe\{}", self.endpoint))?;
        stream.write_all(self.token.as_bytes())?;
        crate::Runtime::from_remote(crate::process::Remote::from_io(
            stream.try_clone()?,
            stream,
            None,
            timeout,
        )?)
    }
}

#[cfg(any(target_os = "linux", windows))]
fn lease_path(path: &str, pin: &str) -> bool {
    let mut parts = path.split('/');
    let (Some("artifacts"), Some(target), Some(digest), Some(file), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    !target.is_empty()
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && digest == pin
        && file
            .strip_suffix("-provider")
            .or_else(|| file.strip_suffix("-provider.exe"))
            .is_some_and(|name| {
                name.len() <= 64
                    && name.starts_with(|ch: char| ch.is_ascii_lowercase())
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            })
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;

    fn record(endpoint: u8, token: u8, name: &str, lock: u8) -> String {
        let pin = "0".repeat(64);
        format!(
            "prebind-dev-v1\nprebind-dev-{endpoint:064x}\n{token:064x}\nartifacts/test-target/{pin}/{name}-provider\n{pin}\n{lock:064x}\n"
        )
    }

    #[test]
    fn dev_lease_descriptor_accepts_one_or_eight_records() -> Result<()> {
        let first = record(0, 1, "first", 9);
        let one = Lease::parse(&first)?;
        assert_eq!(one.len(), 1);
        let many: String = (0..8)
            .map(|i| record(i, i + 8, &format!("provider_{i}"), 9))
            .collect();
        let leases = Lease::parse(&many)?;
        assert_eq!(leases.len(), 8);
        assert!(leases[7].relative.ends_with("/provider_7-provider"));
        Ok(())
    }

    #[test]
    fn dev_lease_descriptor_rejects_malformed_batches_before_connecting() {
        let first = record(0, 1, "first", 9);
        let second = record(2, 3, "second", 9);
        for invalid in [
            String::new(),
            format!("{first}{}", &second[..second.len() - 1]),
            format!("{first}prebind-dev-v1\n"),
            format!("{first}{}", record(0, 3, "second", 9)),
            format!("{first}{}", record(2, 1, "second", 9)),
            format!("{first}{}", record(2, 3, "first", 9)),
            format!("{first}{}", record(2, 3, "second", 8)),
            format!(
                "{first}{}",
                second.replace("second-provider", "../second-provider")
            ),
            format!(
                "{first}{}",
                second.replace("prebind-dev-v1", "prebind-dev-v2")
            ),
            format!("{first}{}", " ".repeat(MAX_DEV_DESCRIPTOR)),
            (0..9)
                .map(|i| record(i, i + 8, &format!("provider_{i}"), 9))
                .collect(),
        ] {
            assert!(Lease::parse(&invalid).is_err());
        }
    }
}

#[doc(hidden)]
pub fn dev_runtime(
    relative: &str,
    pin: &str,
    lock: &str,
    root: &str,
) -> Result<Option<crate::Runtime>> {
    #[cfg(any(target_os = "linux", windows))]
    {
        static LEASES: std::sync::OnceLock<Result<Vec<Lease>>> = std::sync::OnceLock::new();
        let leases = LEASES
            .get_or_init(Lease::read)
            .as_ref()
            .map_err(|error| std::io::Error::new(error.kind(), "invalid or missing dev lease"))?;
        let Some(lease) = leases.iter().find(|lease| lease.relative == relative) else {
            return Ok(None);
        };
        let path = installed_provider(Some(root), relative, lock)?;
        if lease.pin != pin || lease.lock != lock || digest(&path)? != pin {
            return Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "dev lease pin mismatch",
            ));
        }
        lease.connect().map(Some)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (relative, pin, lock, root);
        Err(ErrorKind::Unsupported.into())
    }
}

fn asset(managed: &Path, relative: &Path) -> Result<PathBuf> {
    let mut path = managed.to_path_buf();
    if !private_dir(&fs::symlink_metadata(&path)?) {
        return Err(invalid(
            "expected a private, non-symlink .prebind directory",
        ));
    }
    let mut components = relative.components().peekable();
    if components.peek().is_none() {
        return Err(invalid("expected a relative Prebind asset path"));
    }
    while let Some(component) = components.next() {
        let Component::Normal(part) = component else {
            return Err(invalid("expected a relative Prebind asset path"));
        };
        path.push(part);
        let info = fs::symlink_metadata(&path)?;
        let valid = if components.peek().is_none() {
            info.is_file() && !symlink(&info)
        } else {
            private_dir(&info)
        };
        if !valid {
            return Err(invalid("invalid installed Prebind asset"));
        }
    }
    Ok(path)
}

fn symlink(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if info.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    info.file_type().is_symlink()
}

fn private_dir(info: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if info.permissions().mode() & 0o077 != 0 {
            return false;
        }
    }
    info.is_dir() && !symlink(info)
}

#[doc(hidden)]
#[macro_export]
macro_rules! __aot_session {
    (@resolve $dev_root:expr, $relative:literal, $pin:literal, $lock_pin:literal) => {
        $crate::installed_provider($dev_root, $relative, $lock_pin)
    };
    (@resolve $dev_root:expr, $relative:literal, $pin:literal, $lock_pin:literal, $bundle_pin:literal, $target:literal) => {
        $crate::installed_bundled_provider(
            $dev_root,
            $relative,
            $lock_pin,
            $bundle_pin,
            $target,
            $pin,
        )
    };
    (@leased $client:ident, $relative:literal, $pin:literal, $lock_pin:literal) => {
        match (
            option_env!("PREBIND_DEV_PERSIST"),
            option_env!("PREBIND_PACKAGED"),
        ) {
            (Some("1"), None | Some("0")) => {
                match $crate::dev_runtime(
                    $relative,
                    $pin,
                    $lock_pin,
                    env!("CARGO_MANIFEST_DIR"),
                )? {
                    Some(runtime) => $client::resolve(runtime)?,
                    None => connect()?,
                }
            }
            _ => connect()?,
        }
    };
    (@leased $client:ident, $relative:literal, $pin:literal, $lock_pin:literal, $bundle_pin:literal, $target:literal) => {
        // Bundled providers never use dev persistence: a lease cannot carry
        // the companion verification, so the fully verified spawn is the
        // only path even when another provider in the app is persisted.
        connect()?
    };
    ($client:ident, $relative:literal, $pin:literal, $lock_pin:literal $(, $bundle_pin:literal, $target:literal)?) => {
        ::std::thread_local! {
            static __PREBIND_SESSION: ::std::cell::RefCell<::std::option::Option<$client>> =
                const { ::std::cell::RefCell::new(None) };
        }

        /// Launch a new session against the compiled installation.
        pub fn connect() -> $crate::Result<$client> {
            connect_with_timeout(::std::time::Duration::from_secs(5))
        }

        /// Launch a new session with a caller-chosen deadline covering the
        /// handshake and every call. Use a longer deadline for providers whose
        /// cold start legitimately exceeds the default, such as the first
        /// native WebView startup on a machine.
        pub fn connect_with_timeout(timeout: ::std::time::Duration) -> $crate::Result<$client> {
            connect_with_timeout_excluding_env(timeout, &[])
        }

        /// As `connect_with_timeout`, but selected variable names are
        /// removed from the new provider child's inherited environment —
        /// for example host-channel credentials a pure planning provider
        /// must never inherit. Only inheritance is narrowed; the provider
        /// still runs with ordinary OS permissions. Not a sandbox.
        pub fn connect_with_timeout_excluding_env(
            timeout: ::std::time::Duration,
            excluded: &[&str],
        ) -> $crate::Result<$client> {
            let dev_root = match option_env!("PREBIND_PACKAGED") {
                Some("1") => None,
                _ => Some(env!("CARGO_MANIFEST_DIR")),
            };
            let path = $crate::__aot_session!(@resolve dev_root, $relative, $pin, $lock_pin $(, $bundle_pin, $target)?)?;
            $client::resolve($crate::Runtime::spawn_excluding_env(
                &path, $pin, timeout, excluded,
            )?)
        }

        /// Use the lazily initialized session on this thread, without retrying calls.
        pub fn with<R>(call: impl FnOnce(&mut $client) -> $crate::Result<R>) -> $crate::Result<R> {
            __PREBIND_SESSION.with(|cell| {
                let mut session = cell.try_borrow_mut().map_err(|_| {
                    ::std::io::Error::new(
                        ::std::io::ErrorKind::WouldBlock,
                        "Prebind session is already in use on this thread",
                    )
                })?;
                if session.is_none() {
                    *session = Some(
                        $crate::__aot_session!(@leased $client, $relative, $pin, $lock_pin $(, $bundle_pin, $target)?),
                    );
                }
                call(session.as_mut().expect("initialized Prebind session"))
            })
        }

        /// Close the cached session so the next `with` opens a new one.
        pub fn reset() -> $crate::Result<()> {
            __PREBIND_SESSION.with(|cell| {
                let old = cell
                    .try_borrow_mut()
                    .map_err(|_| {
                        ::std::io::Error::new(
                            ::std::io::ErrorKind::WouldBlock,
                            "Prebind session is already in use on this thread",
                        )
                    })?
                    .take();
                drop(old);
                Ok(())
            })
        }
    };
}
