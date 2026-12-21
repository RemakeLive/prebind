#![forbid(unsafe_code)]

#[link::exports(name = "mux_math", version = 1, api = Math)]
pub mod math {
    #[link::export(concurrency = "parallel")]
    pub fn add(a: u64, b: u64) -> u64 {
        a.wrapping_add(b)
    }

    #[link::export(concurrency = "parallel")]
    pub fn gated(gate: String, started: String, value: u64) -> link::Result<u32> {
        use std::time::{Duration, Instant};
        std::fs::write(started, value.to_string())?;
        let until = Instant::now() + Duration::from_secs(10);
        while !std::path::Path::new(&gate).is_file() && Instant::now() < until {
            if link::mux::cancelled() {
                std::fs::write(format!("{gate}.cancelled"), value.to_string())?;
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(std::process::id())
    }

    #[link::export]
    pub fn identity() -> u32 {
        std::process::id()
    }

    #[link::export]
    pub fn fail() -> link::Result<()> {
        Err(std::io::Error::other("ordinary fixture error"))
    }

    #[link::export]
    pub fn hang(pid: String) -> link::Result<()> {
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
    fn add(&mut self, a: u64, b: u64) -> link::Result<u64> {
        Ok(math::add(a, b))
    }

    fn gated(&mut self, gate: String, started: String, value: u64) -> link::Result<u32> {
        math::gated(gate, started, value)
    }

    fn identity(&mut self) -> link::Result<u32> {
        self.next += 1;
        Ok(math::identity().wrapping_add(self.next as u32 - 1))
    }

    fn fail(&mut self) -> link::Result<()> {
        math::fail()
    }

    fn hang(&mut self, pid: String) -> link::Result<()> {
        math::hang(pid)
    }
}

fn main() -> link::Result<()> {
    let name = std::env::current_exe()?;
    let name = name
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if name == "legacy" {
        return link::serve(math::MathService(Stateful::default()));
    }
    let poison = matches!(name, "bad-id" | "bad-size" | "bad-cap");
    if poison {
        return malformed(name);
    }
    link::mux::serve(
        || math::MathService(Stateful::default()),
        link::mux::ServeOptions {
            parallel: math::LINK_PARALLEL_METHODS,
            workers: if name == "single-worker" { 1 } else { 2 },
            ..Default::default()
        },
    )
}

fn malformed(name: &str) -> link::Result<()> {
    use link::json;
    use std::io::{self, Read, Write};

    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let capability = if name == "bad-cap" {
        "link.mux.bad"
    } else {
        "link.mux.v1"
    };
    let hello = json!({
        "capability": capability, "protocol": 2, "contract": math::MathClient::contract(),
        "parallel": [], "workers": 0, "inflight": 1, "payload": link::MAX_FRAME - 4 - 64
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
        if size > link::MAX_FRAME {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; size];
        input.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    write(&mut output, 0, &link::serde_json::to_vec(&hello)?)?;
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
