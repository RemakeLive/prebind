#![forbid(unsafe_code)]

#[prebind::exports(name = "mux_math", version = 1, api = Math)]
pub mod math {
    #[prebind::export(concurrency = "parallel")]
    pub fn add(a: u64, b: u64) -> u64 {
        a.wrapping_add(b)
    }

    #[prebind::export(concurrency = "parallel")]
    pub fn gated(gate: String, started: String, value: u64) -> prebind::Result<u32> {
        use std::time::{Duration, Instant};
        std::fs::write(started, value.to_string())?;
        let until = Instant::now() + Duration::from_secs(10);
        while !std::path::Path::new(&gate).is_file() && Instant::now() < until {
            if prebind::mux::cancelled() {
                std::fs::write(format!("{gate}.cancelled"), value.to_string())?;
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(std::process::id())
    }

    #[prebind::export]
    pub fn identity() -> u32 {
        std::process::id()
    }

    #[prebind::export]
    pub fn fail() -> prebind::Result<()> {
        Err(std::io::Error::other("ordinary fixture error"))
    }

    #[prebind::export]
    pub fn hang(pid: String) -> prebind::Result<()> {
        std::fs::write(pid, std::process::id().to_string())?;
        std::thread::sleep(std::time::Duration::from_secs(20));
        Ok(())
    }
}

#[derive(Default)]
struct Stateful {
    next: u64,
}

impl math::Math for Stateful {
    fn add(&mut self, a: u64, b: u64) -> prebind::Result<u64> {
        Ok(math::add(a, b))
    }

    fn gated(&mut self, gate: String, started: String, value: u64) -> prebind::Result<u32> {
        math::gated(gate, started, value)
    }

    fn identity(&mut self) -> prebind::Result<u32> {
        self.next += 1;
        Ok(math::identity().wrapping_add(self.next as u32 - 1))
    }

    fn fail(&mut self) -> prebind::Result<()> {
        math::fail()
    }

    fn hang(&mut self, pid: String) -> prebind::Result<()> {
        math::hang(pid)
    }
}

fn main() -> prebind::Result<()> {
    let name = std::env::current_exe()?;
    let name = name
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if name == "legacy" {
        return prebind::serve(math::MathService(Stateful::default()));
    }
    let poison = matches!(name, "bad-id" | "bad-size" | "bad-cap");
    if poison {
        return malformed(name);
    }
    prebind::mux::serve(
        || math::MathService(Stateful::default()),
        prebind::mux::ServeOptions {
            parallel: math::PREBIND_PARALLEL_METHODS,
            workers: if name == "single-worker" { 1 } else { 2 },
            ..Default::default()
        },
    )
}

fn malformed(name: &str) -> prebind::Result<()> {
    use prebind::json;
    use std::io::{self, Read, Write};

    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let capability = if name == "bad-cap" {
        "prebind.mux.bad"
    } else {
        "prebind.mux.v1"
    };
    let hello = json!({
        "capability": capability, "protocol": 2, "contract": math::MathClient::contract(),
        "parallel": [], "workers": 0, "inflight": 1, "payload": prebind::MAX_FRAME - 4 - 64
    });
    fn write(out: &mut impl Write, tag: u32, body: &[u8]) -> io::Result<()> {
        out.write_all(&(tag | body.len() as u32).to_le_bytes())?;
        out.write_all(body)?;
        out.flush()
    }
    fn read(input: &mut impl Read) -> io::Result<Vec<u8>> {
        let mut len = [0; 4];
        input.read_exact(&mut len)?;
        let size = (u32::from_le_bytes(len) & 0x7fff_ffff) as usize;
        if size > prebind::MAX_FRAME {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; size];
        input.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    write(&mut output, 0, &prebind::serde_json::to_vec(&hello)?)?;
    let agreement = read(&mut input)?;
    write(&mut output, 0, &agreement)?;
    let _ = read(&mut input)?;
    if name == "bad-size" {
        output.write_all(&0xffff_ffffu32.to_le_bytes())?;
        output.flush()?;
    } else {
        let payload = b"\x81\xa5reply\x82\xa2id\x09\xa4body\xc4\x02\x00\x01";
        write(&mut output, 1 << 31, payload)?;
    }
    let _ = read(&mut input);
    Ok(())
}
