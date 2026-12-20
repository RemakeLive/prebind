#![forbid(unsafe_code)]

use link_portable_example::{
    Appointment, LookupError, Product, Selection, User, UserId, Users, UsersService,
};

struct Provider;

impl Users for Provider {
    fn lookup(
        &mut self,
        requested: UserId,
        fallback: UserId,
    ) -> link::Result<link::Outcome<User, LookupError>> {
        let id = if requested == 0 { fallback } else { requested };
        Ok(match id {
            0 => Err(LookupError::Missing),
            u64::MAX => Err(LookupError::Invalid { value: id }),
            _ => Ok(User {
                name: "Zoë".into(),
                id,
            }),
        })
    }

    fn product(&mut self, id: UserId) -> link::Result<Product> {
        Ok(Product {
            name: "Table".into(),
            id,
        })
    }

    fn selection(&mut self, selection: Selection) -> link::Result<Selection> {
        Ok(selection)
    }

    fn appointment(&mut self, value: Appointment) -> link::Result<Appointment> {
        Ok(value)
    }
}

fn main() -> link::Result<()> {
    link::serve(UsersService(Provider))
}
