#![forbid(unsafe_code)]

#[prebind::library(name = "supervisor_fixture", version = 1)]
pub trait Fixture {
    fn increment(&mut self, amount: u32) -> prebind::Result<u32>;
    fn ordinary_error(&mut self) -> prebind::Result<()>;
    fn ping(&mut self) -> prebind::Result<()>;
    fn stall(&mut self) -> prebind::Result<()>;
    fn terminate(&mut self) -> prebind::Result<()>;
}

struct Provider(u32);

impl Fixture for Provider {
    fn increment(&mut self, amount: u32) -> prebind::Result<u32> {
        self.0 += amount;
        Ok(self.0)
    }
    fn ordinary_error(&mut self) -> prebind::Result<()> {
        Err(std::io::Error::other("ordinary fixture error"))
    }
    fn ping(&mut self) -> prebind::Result<()> {
        Ok(())
    }
    fn stall(&mut self) -> prebind::Result<()> {
        std::thread::sleep(std::time::Duration::from_secs(5));
        Ok(())
    }
    fn terminate(&mut self) -> prebind::Result<()> {
        std::process::exit(9)
    }
}

fn main() -> prebind::Result<()> {
    prebind::serve(FixtureService(Provider(0)))
}
