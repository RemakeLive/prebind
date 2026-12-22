#![forbid(unsafe_code)]

use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

pub mod users {
    include!(env!("PREBIND_PORTABLE_BINDINGS"));
}

fn main() -> prebind::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin] = args.as_slice() else {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "usage: prebind-portable-consumer EXE PIN",
        ));
    };
    let mut client = users::UsersClient::resolve(prebind::Runtime::spawn(
        Path::new(path),
        pin.to_str().ok_or(ErrorKind::InvalidInput)?,
        Duration::from_secs(5),
    )?)?;
    assert_eq!(
        client.lookup(42, 99)?.unwrap(),
        users::User {
            id: 42,
            name: "Zoë".into()
        }
    );
    assert_eq!(client.lookup(0, 0)?, Err(users::LookupError::Missing));
    let product: users::Product = client.product(7)?;
    assert_eq!(product.id, 7);
    assert_eq!(
        client.selection(users::Selection::One((7,)))?,
        users::Selection::One((7,))
    );
    let appointment = users::Appointment {
        id: "00112233-4455-6677-8899-aabbccddeeff".parse()?,
        day: prebind::Date::from_days(i32::MIN),
        starts_at: prebind::Timestamp::from_millis(i64::MIN),
        length: prebind::Duration::from_millis(u64::MAX),
    };
    let returned = client.appointment(appointment.clone())?;
    assert_eq!(returned, appointment);
    let value = prebind::serde_json::to_value(&appointment)?;
    assert_eq!(
        client
            .runtime_mut()
            .call("appointment", prebind::json!({"value": value}))?,
        value
    );
    let mut bad = value;
    bad["id"] = prebind::json!(returned.id.to_string());
    assert!(client
        .runtime_mut()
        .call("appointment", prebind::json!({"value": bad}))
        .is_err());
    assert_eq!(client.appointment(appointment.clone())?, appointment);
    println!("portable generated consumer: Zoë / {}", product.name);
    Ok(())
}
