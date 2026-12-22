#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

pub mod math {
    include!(env!("PREBIND_LITE_MATH"));
}

pub mod users {
    include!(env!("PREBIND_LITE_USERS"));
}

pub mod studio {
    include!(env!("PREBIND_LITE_STUDIO"));
}

fn pinned(args: &[std::ffi::OsString]) -> prebind::Result<prebind::Runtime> {
    prebind::Runtime::spawn(
        Path::new(&args[0]),
        args[1].to_str().ok_or(ErrorKind::InvalidInput)?,
        Duration::from_secs(5),
    )
}

fn main() -> prebind::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 6 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: prebind-lite-example MATH_EXE PIN USERS_EXE PIN STUDIO_EXE PIN",
        ));
    }
    check_math(math::MathClient::resolve(pinned(&args[..2])?)?)?;
    check_users(users::UsersClient::resolve(pinned(&args[2..4])?)?)?;
    check_studio(studio::StudioClient::resolve(pinned(&args[4..])?)?)?;
    println!("Lite IPC: Math, Users, SQLite and PNG passed");
    Ok(())
}

fn check_math(mut api: math::MathClient) -> prebind::Result<()> {
    assert_eq!(api.add_many(vec![(6, 9), (5, 0)])?, vec![15, 5]);
    assert_eq!(api.noop_many(vec![(), ()])?, vec![(), ()]);
    assert!(api.noop_many(Vec::new())?.is_empty());
    assert_eq!(api.lookup(0)?, Err(math::LookupError::Missing));
    assert_eq!(api.lookup(42)?, Ok(math::User { id: 42 }));
    assert_eq!(api.echo_string_ref("Zoë")?, "Zoë");
    let mut text = String::with_capacity(100);
    let capacity = text.capacity();
    api.echo_string_into("Ana", &mut text)?;
    assert_eq!(text, "Ana");
    assert_eq!(text.capacity(), capacity);
    assert!(api.checked(1, 0).is_err());
    assert_eq!(api.checked(8, 2)?, 4);
    assert_eq!(
        api.echo_batch(vec![None, Some(prebind::Uuid([6; 16]))])?,
        vec![None, Some(prebind::Uuid([6; 16]))]
    );
    assert!(api.echo_string_ref(&"A".repeat(prebind::MAX_FRAME)).is_err());
    assert!(api.add_many(vec![(0, 0); prebind::MAX_BATCH + 1]).is_err());
    assert_eq!(api.add(1, 2)?, 3);
    Ok(())
}

fn check_users(mut api: users::UsersClient) -> prebind::Result<()> {
    let id: users::UserId = 42;
    assert_eq!(api.lookup(id, 99)?.unwrap().name, "Zoë");
    assert_eq!(api.lookup(0, 99)?.unwrap().id, 99);
    assert_eq!(
        api.lookup(u64::MAX, 1)?,
        Err(users::LookupError::Invalid { value: u64::MAX })
    );
    assert_eq!(
        api.selection(users::Selection::One((7,)))?,
        users::Selection::One((7,))
    );
    assert_eq!(
        api.selection(users::Selection::Range(7, 9))?,
        users::Selection::Range(7, 9)
    );
    let value = users::Appointment {
        id: "00112233-4455-6677-8899-aabbccddeeff".parse()?,
        day: prebind::Date(i32::MIN),
        starts_at: prebind::Timestamp(-1234),
        length: prebind::Duration(u64::MAX),
    };
    assert_eq!(api.appointment(value.clone())?, value);
    Ok(())
}

fn check_studio(mut api: studio::StudioClient) -> prebind::Result<()> {
    use studio::{Cell, Database, Image};
    let params = vec![
        Cell::Null,
        Cell::Integer(-4),
        Cell::Real(1.25),
        Cell::Text("Zoë".into()),
        Cell::Blob(vec![0, 255].into()),
    ];
    let mut database = Database::open(&mut api, ":memory:".into())?;
    assert_eq!(
        database.query("select ?1, ?2, ?3, ?4, ?5".into(), params.clone(), 2)?,
        vec![params]
    );
    database.close()?;
    let png = include_bytes!("../../resources/fixtures/sample.png");
    {
        let mut image = Image::load(&mut api, png.to_vec().into())?;
        image.resize(16, 12)?;
        assert_eq!(&image.encode()?[16..24], &[0, 0, 0, 16, 0, 0, 0, 12]);
    }
    let id = api.image_load_ref(png)?;
    let mut output = prebind::Bytes(Vec::with_capacity(1024));
    let capacity = output.0.capacity();
    api.image_encode_into(id.clone(), &mut output)?;
    assert_eq!(&output[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(output.0.capacity(), capacity);
    api.image_close(id.clone())?;
    assert!(api.image_encode(id).is_err());
    #[cfg(feature = "composed")]
    {
        let output = studio::ImagePipeline::load(png.to_vec().into())
            .resize(16, 12)
            .blur(0.75)
            .execute(&mut api)?;
        assert_eq!(&output.png[16..24], &[0, 0, 0, 16, 0, 0, 0, 12]);
        assert_eq!(
            api.gunzip(output.gzip, output.png.len().try_into().unwrap())?,
            output.png
        );
        let hash = api.sha256_ref(b"abc")?;
        assert_eq!(
            api.hex_encode_ref(&hash)?,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(studio::ImagePipeline::load(png.to_vec().into())
            .resize(0, 12)
            .execute(&mut api)
            .is_err());
        assert_eq!(
            api.base64_encode_ref(png)?,
            api.base64_encode(png.to_vec().into())?
        );
        println!("Lite IPC: composed image pipeline passed");
    }
    Ok(())
}
