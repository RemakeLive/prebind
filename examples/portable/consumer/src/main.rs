#![forbid(unsafe_code)]

use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

pub mod users {
    include!(env!("LINK_PORTABLE_BINDINGS"));
}

fn main() -> link::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin] = args.as_slice() else {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "usage: link-portable-consumer EXE PIN",
        ));
    };
    let mut client = users::UsersClient::resolve(link::Runtime::spawn(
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
    println!("portable generated consumer: Zoë / {}", product.name);
    Ok(())
}
