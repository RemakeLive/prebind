#![forbid(unsafe_code)]

use prebind_portable_example::{
    Appointment, LookupError, Product, Selection, User, UserId, Users, UsersService,
};

struct Provider;

impl Users for Provider {
    fn lookup(
        &mut self,
        requested: UserId,
        fallback: UserId,
    ) -> prebind::Result<prebind::Outcome<User, LookupError>> {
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

    fn product(&mut self, id: UserId) -> prebind::Result<Product> {
        // The bundle integration test uses this reserved fixture id to check
        // both variables in the actual provider process.
        if id == u64::MAX - 1
            && (std::env::var_os("PREBIND_TEST_EXCLUDED").is_some()
                || std::env::var("PREBIND_TEST_KEPT").as_deref() != Ok("kept"))
        {
            return Err(std::io::Error::other("unexpected provider environment"));
        }
        Ok(Product {
            name: "Table".into(),
            id,
        })
    }

    fn selection(&mut self, selection: Selection) -> prebind::Result<Selection> {
        Ok(selection)
    }

    fn appointment(&mut self, value: Appointment) -> prebind::Result<Appointment> {
        Ok(value)
    }
}

fn main() -> prebind::Result<()> {
    prebind::serve(UsersService(Provider))
}
