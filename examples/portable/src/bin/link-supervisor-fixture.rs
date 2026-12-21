#![forbid(unsafe_code)]

#[link::library(name = "supervisor_fixture", version = 1)]
pub trait Fixture {
    fn increment(&mut self, amount: u32) -> link::Result<u32>;
    fn ordinary_error(&mut self) -> link::Result<()>;
    fn ping(&mut self) -> link::Result<()>;
    fn stall(&mut self) -> link::Result<()>;
    fn terminate(&mut self) -> link::Result<()>;
}

struct Provider(u32);

impl Fixture for Provider {
    fn increment(&mut self, amount: u32) -> link::Result<u32> {
        self.0 += amount;
        Ok(self.0)
    }
    fn ordinary_error(&mut self) -> link::Result<()> {
        Err(std::io::Error::other("ordinary fixture error"))
    }
    fn ping(&mut self) -> link::Result<()> {
        Ok(())
    }
    fn stall(&mut self) -> link::Result<()> {
        std::thread::sleep(std::time::Duration::from_secs(5));
        Ok(())
    }
    fn terminate(&mut self) -> link::Result<()> {
        std::process::exit(9)
    }
}

fn main() -> link::Result<()> {
    link::serve(FixtureService(Provider(0)))
}
