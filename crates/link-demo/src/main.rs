#![forbid(unsafe_op_in_unsafe_fn)]

use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use link_consumer::{required_capacity, Bindings, LibraryV1};

type Operation = fn(&Bindings, &[u8], &mut [u8], u64) -> io::Result<usize>;

link_consumer::import_ops! {
    pub struct TextApi { text_upper, text_trim }
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [artifact, pin] = args.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: link-demo PATH PIN",
        ));
    };
    let pin = pin.to_str().unwrap_or("");
    let artifact = Path::new(artifact);
    // SAFETY: The operator supplies a trusted v1 build in an immutable
    // private directory; this demo never discovers providers itself.
    let api = unsafe { Bindings::load(artifact, pin)? };
    rejected_pins(artifact, pin)?;
    // SAFETY: The same operator-supplied v1 artifact is trusted here.
    unsafe { custom_api(artifact, pin)? };
    names_and_codecs(&api)?;
    typed_api(&api)?;
    compressed_data(&api)?;
    files(&api)?;
    println!("v1 conformance passed (all 24 catalog operations and borrowed-file read)");
    Ok(())
}

unsafe fn custom_api(artifact: &Path, pin: &str) -> io::Result<()> {
    // SAFETY: The caller trusts this artifact, its target query, and text exports.
    let text = unsafe { TextApi::load(artifact, pin)? };
    let mut output = [0; 16];
    let n = text.text_upper(b"hi", &mut output, 0)?;
    check(&output[..n] == b"HI", "custom import uppercase")?;
    let n = text.text_trim(b" hello ", &mut output, 0)?;
    check(
        &output[..n] == b"hello",
        "custom import trim and buffer reuse",
    )?;

    // SAFETY: The same target query is trusted. Invalid names are rejected
    // before lookup, and the caller warrants the ABI for any export requested.
    let library = unsafe { LibraryV1::load(artifact, pin)? };
    for invalid in ["", "_", "a-b", "0x", "read_at", "target", "name\0suffix"] {
        expect_error(unsafe { library.bind(invalid) }, ErrorKind::InvalidInput)?;
    }
    expect_error(
        unsafe { library.bind("link_demo_missing_operation") },
        ErrorKind::InvalidData,
    )
}

fn typed_api(api: &Bindings) -> io::Result<()> {
    check(api.uppercase("ﬃ")? == "FFI", "Unicode uppercase")?;
    check(
        api.lowercase("İ")? == "i\u{307}",
        "expanding Unicode lowercase",
    )?;
    check(api.trim("\u{2003}hello\t")? == "hello", "typed trim")?;
    let input = b"\x00\xffx";
    let hex = api.encode_hex(input)?;
    check(
        hex == "00ff78" && api.decode_hex(&hex)? == input,
        "typed hex",
    )?;
    let base64 = api.encode_base64(input)?;
    check(
        base64 == "AP94" && api.decode_base64(&base64)? == input,
        "typed base64",
    )?;
    let encoded = api.percent_encode(input)?;
    check(
        encoded == "%00%FFx" && api.percent_decode(&encoded)? == input,
        "typed percent",
    )?;
    expect_error(api.decode_hex("g0"), ErrorKind::InvalidInput)?;
    expect_error(api.decode_base64("??=="), ErrorKind::InvalidInput)?;
    expect_error(api.percent_decode("%g0"), ErrorKind::InvalidInput)?;
    let error = api
        .hex_encode(input, &mut [0; 2], 0)
        .expect_err("small buffer");
    check(
        error.kind() == ErrorKind::WriteZero && required_capacity(&error) == Some(6),
        "machine-readable required capacity",
    )?;
    let compressed = api.compress(input)?;
    check(
        api.decompress(&compressed, input.len())? == input,
        "typed gzip",
    )?;
    expect_error(api.decompress(&compressed, 1), ErrorKind::InvalidInput)?;
    expect_error(
        api.decompress(&compressed, usize::MAX),
        ErrorKind::OutOfMemory,
    )?;
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let millis = api.unix_ms()?;
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    check(
        (before.as_millis()..=after.as_millis()).contains(&u128::from(millis)),
        "typed Unix clock",
    )
}

fn check(condition: bool, description: &str) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "conformance failed: {description}"
        )))
    }
}

fn expect_error<T>(result: io::Result<T>, expected: ErrorKind) -> io::Result<()> {
    match result {
        Err(err) if err.kind() == expected => Ok(()),
        Err(err) => Err(io::Error::other(format!(
            "expected {expected:?}, got {err:?}"
        ))),
        Ok(_) => Err(io::Error::other(format!(
            "expected {expected:?}, got success"
        ))),
    }
}

fn rejected_pins(artifact: &Path, pin: &str) -> io::Result<()> {
    let mut wrong = pin.as_bytes().to_vec();
    wrong[0] = if wrong[0] == b'0' { b'1' } else { b'0' };
    let wrong = String::from_utf8(wrong).expect("already verified ASCII pin");
    // SAFETY: The operator supplied the trusted artifact; bad pins must fail
    // before loading. A mismatch here must not authorize another artifact.
    unsafe {
        expect_error(Bindings::load(artifact, ""), ErrorKind::InvalidInput)?;
        expect_error(Bindings::load(artifact, "wrong"), ErrorKind::InvalidInput)?;
        expect_error(
            Bindings::load(artifact, &wrong),
            ErrorKind::PermissionDenied,
        )
    }
}

fn names_and_codecs(api: &Bindings) -> io::Result<()> {
    let cases: &[(&str, Operation, &[u8], &[u8])] = &[
        (
            "basename",
            Bindings::path_basename,
            b"folder/note.txt",
            b"note.txt",
        ),
        (
            "extension",
            Bindings::path_extension,
            b"folder/note.txt",
            b"txt",
        ),
        (
            "parent",
            Bindings::path_parent,
            b"folder/note.txt",
            b"folder",
        ),
        ("stem", Bindings::path_stem, b"folder/note.txt", b"note"),
        (
            "uppercase",
            Bindings::text_upper,
            "Straße".as_bytes(),
            b"STRASSE",
        ),
        (
            "lowercase",
            Bindings::text_lower,
            "ÉCOLE".as_bytes(),
            "école".as_bytes(),
        ),
        (
            "trim",
            Bindings::text_trim,
            "\u{2003}hello\t".as_bytes(),
            b"hello",
        ),
        ("reverse", Bindings::bytes_reverse, b"\0\xffx", b"x\xff\0"),
        ("length", Bindings::bytes_len, b"\0\xffx", b"3"),
        ("hex encode", Bindings::hex_encode, b"\0\xffx", b"00ff78"),
        ("hex decode", Bindings::hex_decode, b"00FF78", b"\0\xffx"),
        (
            "base64 encode",
            Bindings::base64_encode,
            b"\0\xffx",
            b"AP94",
        ),
        (
            "base64 decode",
            Bindings::base64_decode,
            b"AP94",
            b"\0\xffx",
        ),
        (
            "url encode",
            Bindings::url_encode,
            b"a-/ \xff+_~.",
            b"a-%2F%20%FF%2B_~.",
        ),
        (
            "url decode",
            Bindings::url_decode,
            b"a-%2f%20%FF%2B_~.",
            b"a-/ \xff+_~.",
        ),
        ("url literal plus", Bindings::url_decode, b"a+b", b"a+b"),
        (
            "JSON",
            Bindings::json_basenames,
            br#"{"paths":["foo/bar","/"]}"#,
            br#"{"names":["bar",null]}"#,
        ),
        ("OS", Bindings::os_name, b"", env::consts::OS.as_bytes()),
        (
            "arch",
            Bindings::arch_name,
            b"",
            env::consts::ARCH.as_bytes(),
        ),
        ("empty reverse", Bindings::bytes_reverse, b"", b""),
        ("empty length", Bindings::bytes_len, b"", b"0"),
        ("empty parent", Bindings::path_parent, b"name", b""),
    ];
    let mut out = [0xff; 128];
    for (label, op, input, expected) in cases {
        out.fill(0xff);
        let n = op(api, input, &mut out, 0)?;
        check(
            &out[..n] == *expected && out[n..].iter().all(|&b| b == 0xff),
            label,
        )?;
    }
    check(
        api.basename(Path::new("/"))?.is_none(),
        "missing typed basename",
    )?;
    check(
        api.basename(Path::new("café/雪"))? == Some(OsString::from("雪")),
        "owned typed basename",
    )?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let input = std::ffi::OsStr::from_bytes(b"a/\xff\xfe");
        check(
            api.basename(Path::new(input))? == Some(OsString::from_vec(vec![0xff, 0xfe])),
            "non-UTF-8 basename",
        )?;
    }
    #[cfg(target_os = "windows")]
    expect_error(
        api.path_basename(b"path/\xff", &mut out, 0),
        ErrorKind::InvalidInput,
    )?;

    let sha256_abc = [
        0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22,
        0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00,
        0x15, 0xad,
    ];
    check(
        api.sha256_digest(b"abc")? == sha256_abc,
        "SHA-256 known vector",
    )?;
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let n = api.time_unix_ms(b"", &mut out, 0)?;
    let reported: u128 = std::str::from_utf8(&out[..n])
        .map_err(io::Error::other)?
        .parse()
        .map_err(io::Error::other)?;
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    check(
        (before.as_millis()..=after.as_millis()).contains(&reported),
        "clock value",
    )?;
    expect_error(
        api.path_basename(b"abc", &mut [0; 2], 0),
        ErrorKind::WriteZero,
    )?;
    expect_error(api.path_extension(b"abc", &mut out, 0), ErrorKind::NotFound)?;
    for (op, input) in [
        (Bindings::text_upper as Operation, b"\xff".as_slice()),
        (Bindings::hex_decode, b"0g"),
        (Bindings::hex_decode, b"0"),
        (Bindings::base64_decode, b"??=="),
        (Bindings::url_decode, b"a%2"),
        (Bindings::url_decode, b"a%zz"),
        (Bindings::json_basenames, br#"{"paths":[],"unknown":0}"#),
    ] {
        expect_error(op(api, input, &mut out, 0), ErrorKind::InvalidInput)?;
    }
    Ok(())
}

fn compressed_data(api: &Bindings) -> io::Result<()> {
    let input = vec![0xa5; 70_000];
    let mut gzip = vec![0; 2048];
    let gzip_len = api.gzip(&input, &mut gzip, 0)?;
    check(gzip_len < input.len(), "compressible gzip data")?;
    expect_error(api.gzip(&input, &mut [0; 1], 0), ErrorKind::WriteZero)?;
    expect_error(
        api.gunzip(&gzip[..gzip_len], &mut [0; 64], 0),
        ErrorKind::InvalidInput,
    )?;
    expect_error(
        api.gunzip(b"not gzip", &mut [0; 64], 0),
        ErrorKind::InvalidInput,
    )?;
    let mut out = vec![0; input.len()];
    let decoded = api.gunzip(&gzip[..gzip_len], &mut out, 0)?;
    check(
        decoded == input.len() && out == input,
        "large gzip round trip",
    )?;
    let empty = api.gzip(b"", &mut gzip, 0)?;
    check(
        api.gunzip(&gzip[..empty], &mut [], 0)? == 0,
        "empty gzip round trip",
    )
}

fn files(api: &Bindings) -> io::Result<()> {
    let tmp = Scratch::new()?;
    let path = tmp.0.join("sample");
    let mut file = File::create_new(&path)?;
    let data: Vec<u8> = (0..70_000).map(|n| (n % 251) as u8).collect();
    file.write_all(&data)?;
    drop(file);
    let file = File::open(&path)?;
    check(api.file_size(&path)? == 70_000, "typed file size")?;
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("temporary path is not UTF-8"))?;

    let mut size = [0; 32];
    let n = api.fs_size(path.as_bytes(), &mut size, 0)?;
    check(&size[..n] == b"70000", "file size")?;
    let mut out = vec![0xff; data.len()];
    let count = api.fs_read(path.as_bytes(), &mut out, 0)?;
    check(count == data.len() && out == data, "full path read")?;
    let mut tail = [0xff; 8];
    let count = api.fs_read(path.as_bytes(), &mut tail, 69_997)?;
    check(
        count == 3 && tail[..3] == data[69_997..] && tail[3..] == [0xff; 5],
        "partial path read",
    )?;
    check(
        api.fs_read(path.as_bytes(), &mut tail, 70_000)? == 0,
        "path EOF",
    )?;
    expect_error(
        api.fs_read(path.as_bytes(), &mut tail, u64::MAX),
        ErrorKind::InvalidInput,
    )?;

    let count = api.read_at(&file, &mut out, 0)?;
    check(
        count == data.len() && out == data,
        "full borrowed-file read",
    )?;
    let count = api.read_at(&file, &mut tail, 69_997)?;
    check(
        count == 3 && tail[..3] == data[69_997..],
        "partial borrowed-file read",
    )?;
    check(
        api.read_at(&file, &mut tail, 70_000)? == 0,
        "borrowed-file EOF",
    )?;
    check(
        api.read_at(&file, &mut [], 0)? == 0,
        "empty borrowed-file read",
    )?;
    expect_error(
        api.read_at(&file, &mut tail, u64::MAX),
        ErrorKind::InvalidInput,
    )?;
    check(
        file.metadata()?.len() == 70_000,
        "original descriptor remains open",
    )
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> io::Result<Self> {
        let parent = env::temp_dir();
        let builder = fs::DirBuilder::new();
        #[cfg(target_os = "linux")]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        for suffix in 0..128 {
            let path = parent.join(format!("link-demo-{}-{suffix}", std::process::id()));
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "no unique temporary directory",
        ))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
