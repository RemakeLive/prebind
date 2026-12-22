use std::ffi::OsStr;
use std::io::{self, Cursor, ErrorKind};
use std::sync::mpsc::{self, Receiver, TrySendError};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfigRange};
use rodio::Decoder;

use crate::{bounded, invalid, media, DEADLINE};

const CHANNELS: u16 = 2;
const RATE: u32 = 48_000;
const MAX_SAMPLES: usize = RATE as usize * CHANNELS as usize;

#[derive(Default)]
pub(crate) struct Permissions {
    playback: bool,
    capture: bool,
}

impl Permissions {
    pub(crate) fn from_env() -> Self {
        Self::new(
            std::env::var_os("PREBIND_SERVICES_AUDIO_PLAYBACK").as_deref(),
            std::env::var_os("PREBIND_SERVICES_AUDIO_CAPTURE").as_deref(),
        )
    }

    fn new(playback: Option<&OsStr>, capture: Option<&OsStr>) -> Self {
        Self {
            playback: playback == Some(OsStr::new("1")),
            capture: capture == Some(OsStr::new("1")),
        }
    }

    pub(crate) fn play(&self, wav: Vec<u8>) -> io::Result<()> {
        if !self.playback {
            return Err(denied("Services audio playback denied by policy"));
        }
        let samples = decode(wav)?;
        let start = Instant::now();
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(unavailable)?;
        let (config, format) = stereo_config(
            device
                .supported_output_configs()
                .map_err(|_| unavailable())?,
        )?;
        match format {
            SampleFormat::I16 => play(&device, &config, samples, pcm16, start),
            SampleFormat::F32 => play(&device, &config, samples, |sample| sample, start),
            _ => Err(unavailable()),
        }
    }

    pub(crate) fn capture(&self, milliseconds: u32) -> io::Result<Vec<u8>> {
        if !self.capture {
            return Err(denied("Services audio capture denied by policy"));
        }
        let count = sample_count(milliseconds)?;
        let start = Instant::now();
        let device = cpal::default_host()
            .default_input_device()
            .ok_or_else(unavailable)?;
        let (config, format) = stereo_config(
            device
                .supported_input_configs()
                .map_err(|_| unavailable())?,
        )?;
        let samples = match format {
            SampleFormat::I16 => capture(&device, &config, count, Some::<i16>, start)?,
            SampleFormat::F32 => capture(&device, &config, count, finite_pcm16, start)?,
            _ => return Err(unavailable()),
        };
        Ok(encode(&samples))
    }
}

fn sample_count(milliseconds: u32) -> io::Result<usize> {
    if !(1..=1000).contains(&milliseconds) {
        return Err(invalid("Services audio duration must be 1–1000 ms"));
    }
    Ok(milliseconds as usize * (MAX_SAMPLES / 1000))
}

fn decode(wav: Vec<u8>) -> io::Result<Vec<f32>> {
    bounded(wav.len())?;
    let header = media::wav_samples(&wav)?;
    if (
        header.encoding,
        header.bits,
        header.channels,
        header.sample_rate,
    ) != (1, 16, CHANNELS, RATE)
        || header.samples > MAX_SAMPLES
    {
        return Err(invalid(
            "Services playback requires at most 1000 ms of stereo PCM16 WAV at 48 kHz",
        ));
    }
    let bad_wav = || {
        io::Error::new(
            ErrorKind::InvalidData,
            "Services could not decode playback WAV",
        )
    };
    let decoder = Decoder::new_wav(Cursor::new(wav)).map_err(|_| bad_wav())?;
    let mut samples = Vec::with_capacity(header.samples);
    for sample in decoder.take(header.samples + 1) {
        if !sample.is_finite() || samples.len() == header.samples {
            return Err(bad_wav());
        }
        samples.push(sample);
    }
    if samples.len() != header.samples {
        return Err(bad_wav());
    }
    Ok(samples)
}

fn encode(samples: &[i16]) -> Vec<u8> {
    let size = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + size as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0");
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * u32::from(CHANNELS) * 2).to_le_bytes());
    wav.extend_from_slice(&(CHANNELS * 2).to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&size.to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

fn stereo_config(
    ranges: impl Iterator<Item = SupportedStreamConfigRange>,
) -> io::Result<(StreamConfig, SampleFormat)> {
    ranges
        .filter(|range| {
            range.channels() == CHANNELS
                && range.min_sample_rate().0 <= RATE
                && range.max_sample_rate().0 >= RATE
        })
        .filter_map(|range| match range.sample_format() {
            SampleFormat::I16 => Some((0, range)),
            SampleFormat::F32 => Some((1, range)),
            _ => None,
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, range)| {
            let supported = range.with_sample_rate(cpal::SampleRate(RATE));
            (supported.config(), supported.sample_format())
        })
        .ok_or_else(unavailable)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Stream,
    Samples,
}

type Outcome<T> = Result<T, Failure>;

fn wait<T>(stream: Stream, signal: Receiver<Outcome<T>>, start: Instant) -> io::Result<T> {
    let end = start + DEADLINE;
    if Instant::now() >= end {
        return Err(timed_out());
    }
    stream.play().map_err(|_| unavailable())?;
    let remaining = end
        .checked_duration_since(Instant::now())
        .ok_or_else(timed_out)?;
    let result = signal.recv_timeout(remaining);
    drop(stream);
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(Failure::Samples)) => Err(io::Error::new(
            ErrorKind::InvalidData,
            "Services audio stream returned invalid samples",
        )),
        Ok(Err(Failure::Stream)) | Err(mpsc::RecvTimeoutError::Disconnected) => Err(unavailable()),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(timed_out()),
    }
}

fn play<T: SizedSample + Default>(
    device: &Device,
    config: &StreamConfig,
    samples: Vec<f32>,
    convert: impl Fn(f32) -> T + Send + 'static,
    start: Instant,
) -> io::Result<()> {
    let (send, signal) = mpsc::sync_channel(1);
    let error = send.clone();
    let mut position = 0;
    let mut sent = false;
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                let complete = fill(data, &samples, &mut position, &convert);
                if !sent && !matches!(complete, Ok(false)) {
                    sent = true;
                    let _ = send.try_send(complete.map(|_| ()));
                }
            },
            move |_| {
                let _ = error.try_send(Err(Failure::Stream));
            },
            Some(DEADLINE),
        )
        .map_err(|_| unavailable())?;
    wait(stream, signal, start)
}

fn fill<T: Default>(
    data: &mut [T],
    samples: &[f32],
    position: &mut usize,
    convert: impl Fn(f32) -> T,
) -> Outcome<bool> {
    if !data.len().is_multiple_of(usize::from(CHANNELS)) {
        data.fill_with(T::default);
        return Err(Failure::Samples);
    }
    if data.is_empty() {
        return Ok(false);
    }
    let pending = &samples[*position..];
    let count = data.len().min(pending.len());
    for (output, &sample) in data[..count].iter_mut().zip(pending) {
        *output = convert(sample);
    }
    data[count..].fill_with(T::default);
    *position += count;
    Ok(pending.is_empty())
}

fn capture<T: SizedSample>(
    device: &Device,
    config: &StreamConfig,
    count: usize,
    convert: impl Fn(T) -> Option<i16> + Send + 'static,
    start: Instant,
) -> io::Result<Vec<i16>> {
    let (send, signal) = mpsc::sync_channel(1);
    let error = send.clone();
    let mut buffer = vec![0; count];
    let mut position = 0;
    let mut finished = false;
    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                if finished {
                    return;
                }
                let result = match collect(data, &mut buffer, &mut position, &convert) {
                    Ok(false) => return,
                    Ok(true) => Ok(std::mem::take(&mut buffer)),
                    Err(error) => Err(error),
                };
                finished = true;
                if let Err(
                    TrySendError::Full(Ok(samples)) | TrySendError::Disconnected(Ok(samples)),
                ) = send.try_send(result)
                {
                    buffer = samples;
                }
            },
            move |_| {
                let _ = error.try_send(Err(Failure::Stream));
            },
            Some(DEADLINE),
        )
        .map_err(|_| unavailable())?;
    wait(stream, signal, start)
}

fn collect<T: Copy>(
    data: &[T],
    buffer: &mut [i16],
    position: &mut usize,
    convert: impl Fn(T) -> Option<i16>,
) -> Outcome<bool> {
    if !data.len().is_multiple_of(usize::from(CHANNELS)) {
        return Err(Failure::Samples);
    }
    let count = data.len().min(buffer.len() - *position);
    for (stored, &sample) in buffer[*position..*position + count].iter_mut().zip(data) {
        *stored = convert(sample).ok_or(Failure::Samples)?;
    }
    *position += count;
    Ok(*position == buffer.len())
}

fn pcm16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32_768.0).round() as i16
}

fn finite_pcm16(sample: f32) -> Option<i16> {
    sample.is_finite().then(|| pcm16(sample))
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

fn unavailable() -> io::Error {
    io::Error::other("Services default audio device or stereo 48 kHz I16/F32 stream is unavailable")
}

fn timed_out() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "Services audio deadline exceeded")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_and_capture_permissions_are_exact_and_independent() {
        let one = Some(OsStr::new("1"));
        for invalid in [
            None,
            Some(OsStr::new("true")),
            Some(OsStr::new("01")),
            Some(OsStr::new("1 ")),
        ] {
            let playback = Permissions::new(one, invalid);
            assert_eq!(
                playback.capture(1).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
            assert_eq!(
                playback.play(Vec::new()).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
            let capture = Permissions::new(invalid, one);
            assert_eq!(
                capture.play(Vec::new()).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
            assert_eq!(
                capture.capture(1001).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
        }
    }

    #[test]
    fn pcm_round_trip_checks_wav_shape_and_sample_count() -> io::Result<()> {
        let samples = [i16::MIN, -16384, 0, i16::MAX];
        let wav = encode(&samples);
        let decoded = decode(wav.clone())?;
        assert_eq!(decoded.into_iter().map(pcm16).collect::<Vec<_>>(), samples);
        for (index, bytes) in [
            (20, b"\x03\0".as_slice()),
            (22, b"\x01\0"),
            (24, b"\x40\x1f\0\0"),
            (34, b"\x20\0"),
        ] {
            let mut changed = wav.clone();
            changed[index..index + bytes.len()].copy_from_slice(bytes);
            assert!(decode(changed).is_err());
        }
        assert!(decode(wav[..wav.len() - 1].to_vec()).is_err());
        assert!(decode(encode(&[])).is_err());
        assert!(decode(encode(&vec![0; MAX_SAMPLES + 2])).is_err());
        assert_eq!(decode(encode(&vec![0; MAX_SAMPLES]))?.len(), MAX_SAMPLES);
        assert!(sample_count(0).is_err());
        assert_eq!(sample_count(1)?, 96);
        assert_eq!(sample_count(1000)?, MAX_SAMPLES);
        assert!(sample_count(1001).is_err());
        Ok(())
    }

    #[test]
    fn callbacks_pad_and_stop_at_frame_budget() {
        let samples = [-1.0, 0.5, 1.0, -0.5, 0.0, 0.25];
        let mut position = 0;
        let mut output = [0; 4];
        assert_eq!(fill(&mut output, &samples, &mut position, pcm16), Ok(false));
        assert_eq!(output, [i16::MIN, 16384, i16::MAX, -16384]);
        assert_eq!(fill(&mut output, &samples, &mut position, pcm16), Ok(false));
        assert_eq!(output, [0, 8192, 0, 0]);
        assert_eq!(fill(&mut [], &samples, &mut position, pcm16), Ok(false));
        assert_eq!(fill(&mut output, &samples, &mut position, pcm16), Ok(true));
        assert_eq!(output, [0; 4]);
        assert_eq!(
            fill(&mut [9], &samples, &mut position, pcm16),
            Err(Failure::Samples)
        );

        let mut captured = [0; 4];
        let mut position = 0;
        assert_eq!(
            collect(&[-2.0, 2.0], &mut captured, &mut position, finite_pcm16),
            Ok(false)
        );
        assert_eq!(
            collect(
                &[0.5, -0.5, 0.0, 1.0],
                &mut captured,
                &mut position,
                finite_pcm16
            ),
            Ok(true)
        );
        assert_eq!(captured, [i16::MIN, i16::MAX, 16384, -16384]);
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut position = 0;
            assert_eq!(
                collect(&[0.0, value], &mut captured, &mut position, finite_pcm16),
                Err(Failure::Samples)
            );
        }
    }

    #[cfg(target_os = "linux")]
    mod alsa_null {
        use std::env;
        use std::fs;
        use std::process::Command;
        use std::thread;
        use std::time::Duration;

        use super::*;

        const NULL_CONFIG: &[u8] = b"pcm.!default { type null }\n";
        const ENV: [&str; 3] = [
            "ALSA_CONFIG_PATH",
            "PREBIND_SERVICES_AUDIO_PLAYBACK",
            "PREBIND_SERVICES_AUDIO_CAPTURE",
        ];

        #[test]
        fn null_playback_and_capture() -> io::Result<()> {
            let root = tempfile::tempdir()?;
            let config = root.path().canonicalize()?.join("null.conf");
            fs::write(&config, NULL_CONFIG)?;
            let mut child = Command::new(env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "audio::tests::alsa_null::null_only_child",
                    "--nocapture",
                ])
                .env_clear()
                .env(ENV[0], config)
                .env(ENV[1], "1")
                .env(ENV[2], "1")
                .spawn()?;
            let end = Instant::now() + Duration::from_secs(10);
            let result = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(10)),
                    Ok(None) => {
                        break Err(io::Error::new(
                            ErrorKind::TimedOut,
                            "ALSA null test child did not finish",
                        ))
                    }
                    Err(error) => break Err(error),
                }
            };
            if result.is_err() {
                let _ = child.kill();
                let _ = child.wait();
            }
            assert!(result?.success(), "ALSA null test child failed");
            Ok(())
        }

        #[test]
        #[ignore = "private child of the isolated ALSA null smoke"]
        fn null_only_child() -> io::Result<()> {
            assert!(env::vars_os().all(|(key, _)| ENV.iter().any(|name| key == *name)));
            let config =
                std::path::PathBuf::from(env::var_os(ENV[0]).expect("private null config"));
            assert!(config.is_absolute() && config.canonicalize()? == config);
            assert!(fs::symlink_metadata(&config)?.is_file());
            assert_eq!(fs::read(config)?, NULL_CONFIG);
            let api = Permissions::from_env();
            api.play(encode(&vec![0; sample_count(20)?]))?;
            let captured = api.capture(25)?;
            let header = media::wav_samples(&captured)?;
            assert_eq!(
                (
                    header.channels,
                    header.sample_rate,
                    header.bits,
                    header.encoding
                ),
                (CHANNELS, RATE, 16, 1)
            );
            assert_eq!(header.samples, sample_count(25)?);
            assert_eq!(captured.len(), 44 + header.samples * 2);
            Ok(())
        }
    }
}
