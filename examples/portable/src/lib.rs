#![forbid(unsafe_code)]
//! A small portable contract for a users provider.

use prebind::{Date, Duration};

/// Stable user identifier.
pub type UserId = u64;

#[prebind::data]
/// A user with a display name.
pub struct User {
    pub name: String,
    pub id: UserId,
}

#[prebind::data]
/// A distinct product type, even though its wire shape matches `User`.
pub struct Product {
    pub name: String,
    pub id: UserId,
}

#[prebind::error]
/// Application errors are returned as data.
pub enum LookupError {
    Missing,
    Invalid { value: UserId },
}

#[prebind::data]
pub enum Selection {
    Default,
    One((UserId,)),
    Range(UserId, UserId),
}

#[prebind::data]
/// Calendar and clock information for a user's scheduled appointment.
pub struct Appointment {
    pub id: prebind::Uuid,
    pub day: Date,
    pub starts_at: prebind::Timestamp,
    pub length: Duration,
}

#[prebind::library(name = "users", version = 1)]
/// Look up users or products.
pub trait Users {
    /// Lookup is positional: the requested ID comes before the fallback ID.
    fn lookup(
        &mut self,
        requested: UserId,
        fallback: UserId,
    ) -> prebind::Result<prebind::Outcome<User, LookupError>>;
    fn product(&mut self, id: UserId) -> prebind::Result<Product>;
    fn selection(&mut self, selection: Selection) -> prebind::Result<Selection>;
    fn appointment(&mut self, value: Appointment) -> prebind::Result<Appointment>;
}
