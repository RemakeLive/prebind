#![forbid(unsafe_code)]

/// A stateless math service authored as ordinary Rust functions.
#[prebind::exports(name = "math", version = 1, api = Math)]
pub mod math {
    pub type Ticket = u64;

    #[prebind::data]
    #[derive(Debug, PartialEq)]
    pub struct User {
        pub id: Ticket,
    }

    #[prebind::error]
    #[derive(Debug, PartialEq)]
    pub enum LookupError {
        Missing,
    }

    fn add_values(a: u64, b: u64) -> u64 {
        a.saturating_add(b)
    }

    /// Add two numbers without overflowing.
    #[prebind::export]
    pub fn add(a: u64, b: u64) -> u64 {
        add_values(a, b)
    }

    #[prebind::export]
    pub fn lookup(id: Ticket) -> Result<User, LookupError> {
        match id {
            0 => Err(LookupError::Missing),
            id => Ok(User { id }),
        }
    }

    #[prebind::export(name = echo_u64, ty = u64)]
    #[prebind::export(name = echo_string, ty = String)]
    #[prebind::export(name = echo_batch, ty = Vec<Option<prebind::Uuid>>)]
    pub fn echo<T>(value: T) -> T {
        value
    }

    #[prebind::export(name = pair_names, ty = String)]
    pub fn pair<T>(given: T, previous: Option<T>) -> (T, Option<T>) {
        (given, previous)
    }

    #[prebind::export]
    pub fn noop() {}

    #[prebind::export]
    pub fn checked(dividend: u64, divisor: u64) -> prebind::Result<u64> {
        dividend
            .checked_div(divisor)
            .ok_or_else(|| std::io::Error::other("zero divisor"))
    }
}
