#![forbid(unsafe_code)]

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
compile_error!("prebind supports Linux and Windows");

pub mod path {
    use std::ffi::OsStr;
    use std::path::Path;

    /// Returns a filename borrowed from the input path.
    ///
    /// ```compile_fail
    /// use prebind_util::path::basename;
    /// use std::path::PathBuf;
    ///
    /// let name = {
    ///     let path = PathBuf::from("data/file");
    ///     basename(&path).unwrap()
    /// };
    /// println!("{}", name.to_string_lossy());
    /// ```
    #[inline]
    pub fn basename(p: &Path) -> Option<&OsStr> {
        p.file_name()
    }

    /// Visits borrowed basenames without allocating or converting to UTF-8.
    #[inline]
    pub fn basename_iter<P: AsRef<Path>>(
        paths: &[P],
    ) -> impl ExactSizeIterator<Item = Option<&OsStr>> + DoubleEndedIterator + '_ {
        paths.iter().map(|p| basename(p.as_ref()))
    }

    #[inline]
    pub fn basenames(paths: &[String]) -> Vec<Option<String>> {
        paths
            .iter()
            .map(|p| basename(Path::new(p)).map(|s| s.to_str().unwrap().to_owned()))
            .collect()
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub mod fs {
    use std::fs::File;
    use std::io;
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::FileExt;
    #[cfg(target_os = "windows")]
    use std::os::windows::fs::FileExt;

    /// Reads at an absolute file offset. This does not change the cursor on
    /// Linux, but does change it on Windows.
    ///
    /// ```compile_fail
    /// use prebind_util::fs::read_at;
    /// use std::{fs::File, io};
    ///
    /// fn reuse(file: &File) -> io::Result<()> {
    ///     let mut buffer = [0; 8];
    ///     let first = &mut buffer[..4];
    ///     read_at(file, first, 0)?;
    ///     read_at(file, &mut buffer[..4], 4)?;
    ///     println!("{}", first[0]);
    ///     Ok(())
    /// }
    /// ```
    #[inline]
    pub fn read_at(f: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        #[cfg(target_os = "linux")]
        {
            f.read_at(buf, offset)
        }
        #[cfg(target_os = "windows")]
        {
            f.seek_read(buf, offset)
        }
    }

    /// Fills the buffer at an absolute offset. This does not change the cursor
    /// on Linux, but does change it on Windows if data is read.
    ///
    /// On early EOF, returns [`io::ErrorKind::UnexpectedEof`]. After an error,
    /// the contents of the buffer are unspecified.
    #[inline]
    pub fn read_exact_at(f: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            f.read_exact_at(buf, offset)
        }
        #[cfg(target_os = "windows")]
        {
            let mut remaining = buf;
            let mut offset = offset;
            while !remaining.is_empty() {
                match read_at(f, remaining, offset) {
                    Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(n) => {
                        remaining = &mut remaining[n..];
                        if !remaining.is_empty() {
                            offset = offset
                                .checked_add(n as u64)
                                .ok_or(io::ErrorKind::InvalidInput)?;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err),
                }
            }
            Ok(())
        }
    }
}

#[cfg(feature = "json")]
mod json {
    use jzon::{FromJson, ToJson};

    use crate::path;

    #[derive(jzon::FromJson, jzon::ToJson)]
    #[serde(deny_unknown_fields)]
    pub struct Paths {
        pub paths: Vec<String>,
    }

    #[derive(jzon::FromJson, jzon::ToJson)]
    pub struct Names {
        pub names: Vec<Option<String>>,
    }

    pub fn basenames_json(input: &str) -> Result<String, jzon::Error> {
        let request = Paths::from_json_str(input)?;
        Ok(Names {
            names: path::basenames(&request.paths),
        }
        .to_json_string())
    }
}

#[cfg(feature = "json")]
pub use json::{basenames_json, Names, Paths};
