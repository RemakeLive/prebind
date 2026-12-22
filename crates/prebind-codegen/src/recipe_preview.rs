impl Adapter {
    fn preview(
        &mut self,
        png: ::prebind::Bytes,
        steps: Vec<ImageStep>,
    ) -> ::prebind::Result<PreviewOutput> {
        validate_preview_steps(&steps)?;
        let mut image = Image::load(self, png)?;
        for step in steps {
            match step {
                ImageStep::Resize { width, height } => image.resize(width, height)?,
                ImageStep::Blur(sigma) => image.blur(sigma)?,
            }
        }
        let png = image.encode()?;
        image.close()?;
        let len = png
            .len()
            .try_into()
            .map_err(|_| ::std::io::ErrorKind::InvalidData)?;
        let gzip = self.common().gzip(png.clone())?;
        // Include base64 expansion and enough framing overhead for either protocol encoding.
        if (png.len().div_ceil(3) + gzip.len().div_ceil(3)) * 4 + 128 > ::prebind::MAX_FRAME {
            return Err(::std::io::Error::new(
                ::std::io::ErrorKind::InvalidData,
                "preview exceeds aggregate frame limit",
            ));
        }
        if self.common().gunzip(gzip.clone(), len)? != png {
            return Err(::std::io::Error::new(
                ::std::io::ErrorKind::InvalidData,
                "gzip round trip did not preserve the PNG",
            ));
        }
        Ok(PreviewOutput { png, gzip })
    }
}

fn validate_preview_steps(steps: &[ImageStep]) -> ::prebind::Result<()> {
    use ::std::io::{Error, ErrorKind::InvalidInput};
    const AXIS: u64 = 1024;
    const PIXELS: u64 = 256 * 1024;
    const WORK: u64 = 24 * 1024 * 1024;
    if steps.len() > 8 {
        return Err(Error::new(
            InvalidInput,
            "image pipeline exceeds eight steps",
        ));
    }
    // Start with conservative input bounds; the decoder subsequently verifies the PNG.
    let mut pixels = PIXELS;
    let mut axis = AXIS;
    let mut work = PIXELS;
    for step in steps {
        work += match *step {
            ImageStep::Resize { width, height } => {
                let (width, height) = (u64::from(width), u64::from(height));
                let next = width * height;
                if next == 0 || next > PIXELS || width > AXIS || height > AXIS {
                    return Err(Error::new(
                        InvalidInput,
                        "invalid pipeline resize dimensions",
                    ));
                }
                let cost = pixels + next + axis * width.max(height);
                pixels = next;
                axis = width.max(height);
                cost
            }
            ImageStep::Blur(sigma) => {
                if !sigma.is_finite() || !(0.0..=8.0).contains(&sigma) {
                    return Err(Error::new(
                        InvalidInput,
                        "blur sigma must be finite and between 0 and 8",
                    ));
                }
                2 * pixels * (1 + 2 * (2.0 * sigma).ceil() as u64)
            }
        };
        if work > WORK {
            return Err(Error::new(
                InvalidInput,
                "image pipeline exceeds work budget",
            ));
        }
    }
    Ok(())
}
