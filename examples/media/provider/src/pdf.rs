use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use prebind::distribution::valid_pin;
use prebind::Result;
use pdfium_render::prelude::{PdfDocument, PdfRenderConfig, PdfSecurityHandlerRevision, Pdfium};

use crate::{engine::symlink_or_reparse, invalid, MAX_INPUT};

const MAX_PAGES: u32 = 1024;
const MAX_SIDE: u32 = 256;

#[derive(Default)]
pub(super) struct Config {
    pub(super) path: Option<PathBuf>,
    pub(super) pin: Option<String>,
}

impl Config {
    fn verify(&self) -> Result<&Path> {
        let Some((path, pin)) = self.path.as_deref().zip(self.pin.as_deref()) else {
            return Err(denied(
                "Media PDFium access denied; a path and SHA-256 pin are required",
            ));
        };
        if !valid_pin(pin) {
            return Err(denied("Media PDFium requires a valid SHA-256 pin"));
        }
        let bad_path =
            || denied("Media PDFium requires an absolute local regular library without symlinks");
        if !path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
        {
            return Err(bad_path());
        }
        #[cfg(windows)]
        {
            use std::path::Prefix;
            if !path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("dll"))
                || path.components().any(|part| match part {
                    Component::Prefix(prefix) => {
                        !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
                    }
                    Component::Normal(name) => name.to_string_lossy().contains(':'),
                    _ => false,
                })
            {
                return Err(bad_path());
            }
        }
        for (index, ancestor) in path.ancestors().enumerate() {
            let info = fs::symlink_metadata(ancestor).map_err(|_| bad_path())?;
            let regular = if index == 0 {
                info.is_file()
            } else {
                info.is_dir()
            };
            if !regular || symlink_or_reparse(&info) {
                return Err(bad_path());
            }
        }
        let digest =
            prebind::digest(path).map_err(|_| denied("Could not verify the Media PDFium library"))?;
        if !digest.eq_ignore_ascii_case(pin) {
            return Err(denied("Media PDFium library pin mismatch"));
        }
        Ok(path)
    }

    fn open(&self) -> Result<Pdfium> {
        let path = self.verify()?;
        static BIND_ATTEMPTED: OnceLock<()> = OnceLock::new();
        BIND_ATTEMPTED
            .set(())
            .map_err(|_| failure("Media PDFium binding already attempted"))?;
        Pdfium::bind_to_library(path)
            .map(Pdfium::new)
            .map_err(|_| failure("Could not bind the pinned Media PDFium library"))
    }
}

pub(super) enum Session {
    Pending(Config),
    Ready(Pdfium),
    Failed(ErrorKind),
}

impl Default for Session {
    fn default() -> Self {
        Self::Pending(Config::default())
    }
}

impl Session {
    pub(super) fn configured() -> Self {
        Self::Pending(Config {
            path: env::var_os("PREBIND_MEDIA_PDFIUM").map(PathBuf::from),
            pin: env::var("PREBIND_MEDIA_PDFIUM_SHA256").ok(),
        })
    }

    fn pdfium(&mut self) -> Result<&Pdfium> {
        if let Self::Pending(config) = self {
            match config.open() {
                Ok(pdfium) => *self = Self::Ready(pdfium),
                Err(error) => {
                    *self = Self::Failed(error.kind());
                    return Err(error);
                }
            }
        }
        match self {
            Self::Ready(pdfium) => Ok(pdfium),
            Self::Failed(kind) => Err(io::Error::new(*kind, "Media PDFium session is unavailable")),
            Self::Pending(_) => unreachable!(),
        }
    }

    fn document<'a>(&'a mut self, bytes: &'a [u8]) -> Result<(PdfDocument<'a>, u32)> {
        if !bytes.starts_with(b"%PDF-") || bytes.len() > MAX_INPUT {
            return Err(invalid("Media requires a PDF of at most 256 KiB"));
        }
        let document = self
            .pdfium()?
            .load_pdf_from_byte_slice(bytes, None)
            .map_err(|_| bad_pdf("Media PDF could not be opened"))?;
        if document.form().is_some()
            || !matches!(
                document.permissions().security_handler_revision(),
                Ok(PdfSecurityHandlerRevision::Unprotected)
            )
        {
            return Err(bad_pdf(
                "Media PDF forms and protected documents are not supported",
            ));
        }
        let pages = u32::try_from(document.pages().len())
            .ok()
            .filter(|count| (1..=MAX_PAGES).contains(count))
            .ok_or_else(|| bad_pdf("Media PDF must contain 1–1024 pages"))?;
        Ok((document, pages))
    }

    pub(super) fn page_count(&mut self, bytes: &[u8]) -> Result<u32> {
        self.document(bytes).map(|(_, count)| count)
    }

    pub(super) fn render(
        &mut self,
        bytes: &[u8],
        page: u32,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>> {
        if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
            return Err(invalid("Media PDF render dimensions must be 1–256 pixels"));
        }
        if page >= MAX_PAGES {
            return Err(invalid("Media PDF page index is out of range"));
        }
        let (document, count) = self.document(bytes)?;
        if page >= count {
            return Err(invalid("Media PDF page index is out of range"));
        }
        let page = document
            .pages()
            .get(page as i32)
            .map_err(|_| bad_pdf("Media PDF page could not be opened"))?;
        let sx = scale(width, page.width().value)?;
        let sy = scale(height, page.height().value)?;
        let config = PdfRenderConfig::new()
            .set_fixed_size(width as i32, height as i32)
            .scale_page_width_by_factor(sx)
            .scale_page_height_by_factor(sy)
            .render_form_data(false)
            .render_annotations(false);
        let pixels = page
            .render_with_config(&config)
            .map_err(|_| bad_pdf("Media PDF page could not be rendered"))?;
        if pixels.width() != width as i32 || pixels.height() != height as i32 {
            return Err(bad_pdf(
                "Media PDF bitmap dimensions do not match the request",
            ));
        }
        let rgba = pixels.as_rgba_bytes();
        if rgba.len() != (width * height * 4) as usize {
            return Err(bad_pdf("Media PDF bitmap size does not match packed RGBA8"));
        }
        Ok(rgba)
    }
}

fn scale(size: u32, points: f32) -> Result<f32> {
    let scale = size as f32 / points;
    if !points.is_finite() || !scale.is_finite() || scale <= 0.0 {
        return Err(bad_pdf("Media PDF page dimensions are invalid"));
    }
    Ok(scale)
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

fn failure(message: &'static str) -> io::Error {
    io::Error::other(message)
}

fn bad_pdf(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}
