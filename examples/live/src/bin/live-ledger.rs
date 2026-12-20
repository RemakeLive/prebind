#![forbid(unsafe_code)]

use link_live_example::{Ledger, LedgerService};

#[derive(Default)]
struct Balance(u64);

impl Ledger for Balance {
    fn deposit(&mut self, amount: u64) -> link::Result<u64> {
        self.0 = self
            .0
            .checked_add(amount)
            .ok_or_else(|| std::io::Error::other("balance overflow"))?;
        Ok(self.0)
    }

    fn balance(&mut self) -> link::Result<u64> {
        Ok(self.0)
    }
}

fn main() -> link::Result<()> {
    link::serve(LedgerService(Balance::default()))
}
