#![forbid(unsafe_code)]

use std::env;
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind, Read, Write};

use opencv::{core, imgproc, prelude::*};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).take(6).collect();
    let (width, height, low, high) = parse(&args)?;
    let pixels = usize::from(width) * usize::from(height);
    let input = read_frame(io::stdin().lock(), pixels * 4)?;
    let engine = |_| io::Error::other("OpenCV Canny operation failed");
    core::set_num_threads(1).map_err(engine)?;
    let rgba = core::Mat::from_slice(&input).map_err(engine)?;
    let rgba = rgba.reshape(4, i32::from(height)).map_err(engine)?;
    let mut gray = core::Mat::default();
    imgproc::cvt_color_def(&rgba, &mut gray, imgproc::COLOR_RGBA2GRAY).map_err(engine)?;
    let mut edges = core::Mat::default();
    imgproc::canny_def(&gray, &mut edges, f64::from(low), f64::from(high)).map_err(engine)?;
    if edges.rows() != i32::from(height)
        || edges.cols() != i32::from(width)
        || edges.channels() != 1
    {
        return Err(bad_output());
    }
    let mask = edges.data_bytes().map_err(engine)?;
    if mask.len() != pixels || !mask.iter().all(|&byte| matches!(byte, 0 | 255)) {
        return Err(bad_output());
    }
    let mut stdout = io::stdout().lock();
    stdout.write_all(b"LCV1")?;
    stdout.write_all(mask)?;
    stdout.flush()
}

fn parse(args: &[OsString]) -> io::Result<(u16, u16, u8, u8)> {
    let [command, width, height, low, high] = args else {
        return Err(bad_args());
    };
    if command != "canny-v1" {
        return Err(bad_args());
    }
    let width: u16 = decimal(width)
        .filter(|width| (1..=256).contains(width))
        .ok_or_else(bad_args)?;
    let height: u16 = decimal(height)
        .filter(|height| (1..=256).contains(height))
        .ok_or_else(bad_args)?;
    let low: u8 = decimal(low).ok_or_else(bad_args)?;
    let high: u8 = decimal(high)
        .filter(|&high| low < high)
        .ok_or_else(bad_args)?;
    Ok((width, height, low, high))
}

fn decimal<T: std::str::FromStr>(arg: &OsStr) -> Option<T> {
    let arg = arg.to_str()?;
    if arg.is_empty()
        || arg.len() > 3
        || !arg.bytes().all(|byte| byte.is_ascii_digit())
        || (arg.len() > 1 && arg.starts_with('0'))
    {
        return None;
    }
    arg.parse().ok()
}

fn read_frame(reader: impl Read, bytes: usize) -> io::Result<Vec<u8>> {
    let mut input = Vec::with_capacity(bytes + 1);
    reader.take((bytes + 1) as u64).read_to_end(&mut input)?;
    if input.len() != bytes {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected exactly one packed RGBA8 frame",
        ));
    }
    Ok(input)
}

fn bad_args() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        "expected canny-v1 WIDTH HEIGHT LOW HIGH with dimensions 1–256 and ordered u8 thresholds",
    )
}

fn bad_output() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        "OpenCV returned an invalid Canny mask",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_fixed_operation_and_bounded_arguments() {
        let parse =
            |words: &[&str]| super::parse(&words.iter().map(OsString::from).collect::<Vec<_>>());
        assert_eq!(
            parse(&["canny-v1", "256", "1", "0", "255"]).unwrap(),
            (256, 1, 0, 255)
        );
        for args in [
            &["canny-v1", "1", "1", "20"][..],
            &["canny-v1", "1", "1", "20", "100", "more"],
            &["arbitrary", "1", "1", "20", "100"],
            &["canny-v1", "0", "1", "20", "100"],
            &["canny-v1", "1", "257", "20", "100"],
            &["canny-v1", "+1", "1", "20", "100"],
            &["canny-v1", "01", "1", "20", "100"],
            &["canny-v1", "1", "1", "100", "100"],
            &["canny-v1", "1", "1", "100", "256"],
        ] {
            assert_eq!(parse(args).unwrap_err().kind(), ErrorKind::InvalidInput);
        }
        assert_eq!(read_frame(&[1, 3, 5, 0][..], 4).unwrap(), [1, 3, 5, 0]);
        assert!(read_frame(&[0; 3][..], 4).is_err());
        assert!(read_frame(&[0; 5][..], 4).is_err());
    }
}
