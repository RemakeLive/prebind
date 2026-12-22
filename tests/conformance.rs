#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(target_os = "linux")]
use std::fs::OpenOptions;
#[cfg(any(target_os = "linux", target_os = "windows"))]
use std::io::{ErrorKind, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "linux")]
use std::os::unix::fs::FileExt;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

#[cfg(feature = "json")]
use jzon::FromJson;
#[cfg(any(target_os = "linux", target_os = "windows"))]
use prebind_util::fs;
use prebind_util::path;
#[cfg(feature = "json")]
use prebind_util::{basenames_json, Names};

#[test]
fn rust_basename_matches_linux_path_semantics_without_length_or_utf8_limits() {
    let long = "x".repeat(7000);
    let cases = [
        "",
        "/",
        ".",
        "..",
        "dir/.",
        "dir/..",
        "dir/file/",
        "café/雪",
        &long,
    ];
    for input in cases {
        let input = Path::new(input);
        assert_eq!(path::basename(input), input.file_name());
    }

    #[cfg(unix)]
    {
        let raw = Path::new(OsStr::from_bytes(b"dir/\xff\xfe"));
        assert_eq!(path::basename(raw), Some(OsStr::from_bytes(b"\xff\xfe")));
    }
    assert_eq!(
        path::basenames(&["café/雪".into(), "/".into(), long.clone()]),
        vec![Some("雪".into()), None, Some(long)]
    );
}

#[cfg(unix)]
#[test]
fn borrowed_iterator_visits_both_ends_and_points_into_input_storage() {
    let paths = [
        PathBuf::from("dir/name"),
        PathBuf::from("/"),
        PathBuf::from(OsStr::from_bytes(b"raw/\xff\xfe")),
    ];
    let mut names = path::basename_iter(&paths);
    assert_eq!(names.len(), 3);
    assert_eq!(names.next(), Some(Some(OsStr::new("name"))));

    let raw_name = names.next_back().flatten().unwrap().as_bytes();
    let original = &paths[2].as_os_str().as_bytes()[4..];
    assert_eq!(raw_name, b"\xff\xfe");
    assert!(std::ptr::eq(raw_name, original));

    assert_eq!(names.len(), 1);
    assert_eq!(names.next_back(), Some(None));
    assert_eq!(names.len(), 0);
    assert_eq!(names.next(), None);
}

#[cfg(feature = "json")]
#[test]
fn json_round_trips_escaped_names_and_absent_basenames() {
    let input = r#"{"paths":["x\/\u96ea","/","x\\y","a/\"",".","a/.."]}"#;
    let output = basenames_json(input).unwrap();
    let decoded = Names::from_json_str(&output).unwrap();
    assert_eq!(
        decoded.names,
        [
            Some("雪".into()),
            None,
            Some(if cfg!(windows) { "y" } else { "x\\y" }.into()),
            Some("\"".into()),
            None,
            None
        ]
    );
    assert_eq!(
        basenames_json(r#"{"paths":["/"]}"#).unwrap(),
        r#"{"names":[null]}"#
    );
    assert_eq!(
        basenames_json(r#"{"paths":[]}"#).unwrap(),
        r#"{"names":[]}"#
    );
}

#[cfg(feature = "json")]
#[test]
fn json_rejects_invalid_records_and_trailing_values() {
    for input in [
        r#"{"paths":["x"],"extra":0}"#,
        r#"{"paths":["x"],"\u006fther":0}"#,
        r#"{"paths":[null]}"#,
        r#"{"paths":["\q"]}"#,
        r#"{"paths":[],"#,
        r#"{"paths":[]} true"#,
        r#"{"paths":[]}{}"#,
        "{}",
    ] {
        assert!(basenames_json(input).is_err(), "accepted {input}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn positional_reads_preserve_cursor_and_unwritten_buffer_bytes() {
    let mut file = tempfile::tempfile().unwrap();
    let data: Vec<_> = (0..80_000).map(|n| (n % 251) as u8).collect();
    file.write_all(&data).unwrap();
    file.seek(SeekFrom::Start(12)).unwrap();

    let mut large = vec![0xff; 70_000];
    assert_eq!(fs::read_at(&file, &mut large, 4).unwrap(), large.len());
    assert_eq!(large, data[4..70_004]);

    let mut partial = [0xff; 8];
    assert_eq!(fs::read_at(&file, &mut partial, 79_997).unwrap(), 3);
    assert_eq!(&partial[..3], &data[79_997..]);
    assert_eq!(&partial[3..], &[0xff; 5]);
    assert_eq!(fs::read_at(&file, &mut partial, 80_000).unwrap(), 0);
    assert_eq!(fs::read_at(&file, &mut [], 0).unwrap(), 0);
    assert_eq!(file.stream_position().unwrap(), 12);
}

#[cfg(target_os = "linux")]
#[test]
fn a_write_only_descriptor_propagates_the_os_read_error() {
    let temp = tempfile::NamedTempFile::new().unwrap();
    let file = OpenOptions::new().write(true).open(temp.path()).unwrap();
    let mut actual = [0xff; 8];
    let expected_error = file.read_at(&mut [0xff; 8], 0).unwrap_err();
    assert_eq!(
        fs::read_at(&file, &mut actual, 0)
            .unwrap_err()
            .raw_os_error(),
        expected_error.raw_os_error()
    );
    assert_eq!(actual, [0xff; 8]);
}

#[cfg(target_os = "linux")]
#[test]
fn exact_reads_fill_the_buffer_or_report_eof_without_changing_the_cursor() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"abcdef").unwrap();
    file.seek(SeekFrom::Start(1)).unwrap();

    let mut exact = [0; 3];
    fs::read_exact_at(&file, &mut exact, 2).unwrap();
    assert_eq!(&exact, b"cde");
    assert_eq!(file.stream_position().unwrap(), 1);

    let mut partial = [0; 4];
    let error = fs::read_exact_at(&file, &mut partial, 4).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
    assert_eq!(file.stream_position().unwrap(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn concurrent_positional_reads_share_a_file_but_not_destination_buffers() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"0123456789").unwrap();
    file.seek(SeekFrom::Start(5)).unwrap();
    let mut left = [0; 3];
    let mut right = [0; 3];

    std::thread::scope(|scope| {
        let a = scope.spawn(|| fs::read_exact_at(&file, &mut left, 1));
        let b = scope.spawn(|| fs::read_exact_at(&file, &mut right, 7));
        a.join().unwrap().unwrap();
        b.join().unwrap().unwrap();
    });

    assert_eq!(&left, b"123");
    assert_eq!(&right, b"789");
    assert_eq!(file.stream_position().unwrap(), 5);
}

#[cfg(target_os = "windows")]
#[test]
fn windows_positional_reads_move_cursor_and_report_early_eof() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"abcdef").unwrap();
    file.seek(SeekFrom::Start(0)).unwrap();
    let mut buf = [0xff; 4];
    assert_eq!(fs::read_at(&file, &mut buf, 4).unwrap(), 2);
    assert_eq!(&buf, b"ef\xff\xff");
    assert_eq!(file.stream_position().unwrap(), 6);

    fs::read_exact_at(&file, &mut buf, 1).unwrap();
    assert_eq!(&buf, b"bcde");
    assert_eq!(file.stream_position().unwrap(), 5);
    let error = fs::read_exact_at(&file, &mut buf, 5).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
}
