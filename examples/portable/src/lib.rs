#![forbid(unsafe_code)]
//! A small portable contract for a users provider.

/// Stable user identifier.
pub type UserId = u64;

#[link::data]
/// A user with a display name.
pub struct User {
    pub name: String,
    pub id: UserId,
}

#[link::data]
/// A distinct product type, even though its wire shape matches `User`.
pub struct Product {
    pub name: String,
    pub id: UserId,
}

#[link::error]
/// Application errors are returned as data.
pub enum LookupError {
    Missing,
    Invalid { value: UserId },
}

#[link::data]
pub enum Selection {
    Default,
    One((UserId,)),
    Range(UserId, UserId),
}

#[link::library(name = "users", version = 1)]
/// Look up users or products.
pub trait Users {
    /// Lookup is positional: the requested ID comes before the fallback ID.
    fn lookup(
        &mut self,
        requested: UserId,
        fallback: UserId,
    ) -> link::Result<link::Outcome<User, LookupError>>;
    fn product(&mut self, id: UserId) -> link::Result<Product>;
    fn selection(&mut self, selection: Selection) -> link::Result<Selection>;
}
