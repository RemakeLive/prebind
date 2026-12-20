use super::*;

const PNG: &[u8] = include_bytes!("../../fixtures/sample.png");

#[test]
fn typed_sqlite_preserves_cells_and_rejects_invalid_values_and_budgets() -> Result<()> {
    let mut engines = Engines::default();
    let db = engines.db_open(":memory:".into())?;
    engines.execute_typed(db.clone(), "CREATE TABLE sample (a,b,c,d,e)".into(), vec![])?;
    let cells = vec![
        Cell::Null,
        Cell::Integer(-8),
        Cell::Real(1.25),
        Cell::Text("Renée 🦀".into()),
        Cell::Blob(Bytes(vec![0, 255])),
    ];
    assert_eq!(
        engines.execute_typed(
            db.clone(),
            "INSERT INTO sample VALUES (?1,?2,?3,?4,?5)".into(),
            cells.clone()
        )?,
        1
    );
    assert_eq!(
        engines.query_typed(
            db.clone(),
            "SELECT * FROM sample WHERE e=?1".into(),
            vec![cells[4].clone()],
            1
        )?,
        [cells]
    );
    for sql in [
        "SELECT 1e999",
        "SELECT CAST(X'FF' AS TEXT)",
        "SELECT zeroblob(300000) UNION ALL SELECT zeroblob(300000)",
        "DELETE FROM sample RETURNING a",
        "SELECT 1; SELECT 2",
    ] {
        assert!(
            engines
                .query_typed(db.clone(), sql.into(), vec![], 2)
                .is_err(),
            "{sql}"
        );
    }
    let wide = format!("SELECT {}", ["1"; 65].join(","));
    assert!(engines.query_typed(db.clone(), wide, vec![], 1).is_err());
    for params in [
        vec![Cell::Real(f64::INFINITY)],
        vec![Cell::Blob(Bytes(vec![0; MAX_BODY]))],
        vec![Cell::Null; 129],
    ] {
        assert!(engines
            .query_typed(db.clone(), "SELECT ?1".into(), params, 1)
            .is_err());
    }
    engines.db_close(db.clone())?;
    assert!(engines
        .query_typed(db, "SELECT 1".into(), vec![], 1)
        .is_err());
    Ok(())
}

#[test]
fn sqlite_reopens_real_files_and_returns_strict_bounded_cells() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("resources.sqlite");
    let path = path.to_str().ok_or(ErrorKind::InvalidInput)?.to_owned();
    let mut engines = Engines::default();
    let id = engines.db_open(path.clone())?;
    engines.db_execute(id.clone(), "CREATE TABLE sample (name TEXT)".into(), vec![])?;
    let value = "it's a bound parameter";
    assert_eq!(
        engines.db_execute(
            id.clone(),
            "INSERT INTO sample VALUES (?1)".into(),
            vec![value.into()]
        )?,
        1
    );
    engines.db_close(id)?;
    let id = engines.db_open(path)?;
    assert_eq!(
        engines.db_query(
            id.clone(),
            "SELECT name, 12, 1.25, NULL FROM sample WHERE name=?1".into(),
            vec![value.into()],
            1
        )?,
        [Row {
            values: vec![
                Some(value.into()),
                Some("12".into()),
                Some("1.25".into()),
                None
            ]
        }],
    );
    for (sql, limit) in [
        ("SELECT CAST(X'FF' AS TEXT)", 1),
        ("SELECT X'FF'", 1),
        (
            "SELECT printf('%0300000d', 1) UNION ALL SELECT printf('%0300000d', 2)",
            2,
        ),
        ("SELECT 1", 1025),
        ("DELETE FROM sample RETURNING name", 1),
        ("SELECT 1; SELECT 2", 1),
    ] {
        assert!(
            engines
                .db_query(id.clone(), sql.into(), vec![], limit)
                .is_err(),
            "{sql}"
        );
    }
    let rows = engines.db_query(
        id,
        "SELECT name FROM sample UNION ALL SELECT 'another'".into(),
        vec![],
        1,
    )?;
    assert_eq!(rows[0].values, [Some(value.into())]);
    Ok(())
}

#[test]
fn image_limits_are_checked_before_replacement() -> Result<()> {
    let mut engines = Engines::default();
    assert!(engines.image_load(vec![0; 8].into()).is_err());
    assert!(engines.image_load(vec![0; MAX_BODY + 1].into()).is_err());
    let id = engines.image_load(PNG.to_vec().into())?;
    let old = engines.image_encode(id.clone())?;
    assert!(engines.image_resize(id.clone(), 1024, 1024).is_err());
    assert!(engines.image_resize(id.clone(), u32::MAX, 1).is_err());
    assert!(engines.image_blur(id.clone(), f32::INFINITY).is_err());
    assert_eq!(engines.image_encode(id.clone())?, old);
    engines.image_resize(id.clone(), 20, 10)?;
    engines.image_blur(id.clone(), 1.0)?;
    let (decoded, _) = media::decode_png(engines.image_encode(id)?, |_| Ok(()))?;
    assert_eq!(decoded.dimensions(), (20, 10));
    Ok(())
}

#[test]
fn wav_gain_saturates_and_malformed_data_does_not_allocate_from_its_claim() -> Result<()> {
    use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
    use std::io::Cursor;

    let mut bytes = Vec::new();
    let mut writer = WavWriter::new(
        Cursor::new(&mut bytes),
        WavSpec {
            channels: 1,
            sample_rate: 8000,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        },
    )
    .map_err(io::Error::other)?;
    for sample in [30_000_i16, -30_000, 400] {
        writer.write_sample(sample).map_err(io::Error::other)?;
    }
    writer.finalize().map_err(io::Error::other)?;
    let mut engines = Engines::default();
    assert!(engines
        .audio_load(bytes[..bytes.len() - 1].to_vec().into())
        .is_err());
    let id = engines.audio_load(bytes.into())?;
    assert!(engines.audio_gain(id.clone(), f32::NAN).is_err());
    assert!(engines.audio_gain(id.clone(), -1.0).is_err());
    engines.audio_gain(id.clone(), 2.0)?;
    let encoded = engines.audio_encode(id)?;
    let samples: hound::Result<Vec<i16>> = WavReader::new(Cursor::new(encoded.as_ref()))
        .map_err(io::Error::other)?
        .samples()
        .collect();
    assert_eq!(
        samples.map_err(io::Error::other)?,
        [i16::MAX, i16::MIN, 800]
    );
    Ok(())
}

#[test]
fn regex_limits_and_closed_handles_are_enforced() -> Result<()> {
    let mut engines = Engines::default();
    assert!(engines.regex_compile("x".repeat(MAX_PATTERN + 1)).is_err());
    assert!(engines.regex_compile("[".into()).is_err());
    let id = engines.regex_compile("[0-9]+".into())?;
    assert!(engines
        .regex_test(id.clone(), "a".repeat(MAX_TEXT + 1))
        .is_err());
    assert_eq!(
        engines.regex_find(id.clone(), "v123 or 42".into())?,
        Some("123".into())
    );
    assert!(engines.regex_test(id.clone(), "next 42".into())?);
    engines.regex_close(id.clone())?;
    assert!(engines.regex_test(id, "42".into()).is_err());
    Ok(())
}
