use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::{digest, invalid, Result};

const MAX_LOCK: u64 = 128 * 1024;

pub fn installed_provider(
    dev_root: Option<&str>,
    relative: &str,
    lock_pin: &str,
) -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let parent = executable
        .parent()
        .ok_or_else(|| invalid("executable has no parent"))?;
    let managed = match fs::symlink_metadata(parent.join(".link")) {
        Ok(_) => parent.join(".link"),
        Err(error) if error.kind() == ErrorKind::NotFound => dev_root
            .map(|root| Path::new(root).join(".link"))
            .ok_or_else(|| invalid("packaged Link app requires .link beside the executable"))?,
        Err(error) => return Err(error),
    };
    let lock = asset(&managed, Path::new("link.lock"))?;
    if fs::metadata(&lock)?.len() > MAX_LOCK || digest(&lock)? != lock_pin {
        return Err(invalid(
            "installed Link lock does not match compiled generation",
        ));
    }
    asset(&managed, Path::new(relative))
}

fn asset(managed: &Path, relative: &Path) -> Result<PathBuf> {
    let mut path = managed.to_path_buf();
    if !private_dir(&fs::symlink_metadata(&path)?) {
        return Err(invalid("expected a private, non-symlink .link directory"));
    }
    let mut components = relative.components().peekable();
    if components.peek().is_none() {
        return Err(invalid("expected a relative Link asset path"));
    }
    while let Some(component) = components.next() {
        let Component::Normal(part) = component else {
            return Err(invalid("expected a relative Link asset path"));
        };
        path.push(part);
        let info = fs::symlink_metadata(&path)?;
        let valid = if components.peek().is_none() {
            info.is_file() && !symlink(&info)
        } else {
            private_dir(&info)
        };
        if !valid {
            return Err(invalid("invalid installed Link asset"));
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
    ($client:ident, $relative:literal, $pin:literal, $lock_pin:literal) => {
        ::std::thread_local! {
            static __LINK_SESSION: ::std::cell::RefCell<::std::option::Option<$client>> =
                const { ::std::cell::RefCell::new(None) };
        }

        /// Launch a new session against the compiled installation.
        pub fn connect() -> $crate::Result<$client> {
            let dev_root = match option_env!("LINK_PACKAGED") {
                Some("1") => None,
                _ => Some(env!("CARGO_MANIFEST_DIR")),
            };
            let path = $crate::installed_provider(dev_root, $relative, $lock_pin)?;
            $client::resolve($crate::Runtime::spawn(
                &path,
                $pin,
                ::std::time::Duration::from_secs(5),
            )?)
        }

        /// Use the lazily initialized session on this thread, without retrying calls.
        pub fn with<R>(call: impl FnOnce(&mut $client) -> $crate::Result<R>) -> $crate::Result<R> {
            __LINK_SESSION.with(|cell| {
                let mut session = cell.try_borrow_mut().map_err(|_| {
                    ::std::io::Error::new(
                        ::std::io::ErrorKind::WouldBlock,
                        "Link session is already in use on this thread",
                    )
                })?;
                if session.is_none() {
                    *session = Some(connect()?);
                }
                call(session.as_mut().expect("initialized Link session"))
            })
        }

        /// Close the cached session so the next `with` opens a new one.
        pub fn reset() -> $crate::Result<()> {
            __LINK_SESSION.with(|cell| {
                let old = cell
                    .try_borrow_mut()
                    .map_err(|_| {
                        ::std::io::Error::new(
                            ::std::io::ErrorKind::WouldBlock,
                            "Link session is already in use on this thread",
                        )
                    })?
                    .take();
                drop(old);
                Ok(())
            })
        }
    };
}
