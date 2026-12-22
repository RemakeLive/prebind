use std::io::{self, ErrorKind, Read, Write};

pub(crate) const MAX_FRAME: usize = 1024 * 1024;
const MAX_COMMAND: usize = 4096;

pub(crate) enum Request {
    View(String),
    Command(String, u64, String),
}

impl Request {
    pub(crate) fn encode(
        name: &str,
        generation: u64,
        command: Option<&str>,
    ) -> io::Result<Vec<u8>> {
        if !valid_name(name)
            || command.is_some_and(|text| text.len() > MAX_COMMAND || generation == 0)
            || (command.is_none() && generation != 0)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid module request",
            ));
        }
        let mut bytes = vec![u8::from(command.is_some())];
        bytes.extend(generation.to_le_bytes());
        bytes.push(name.len() as u8);
        bytes.extend(name.as_bytes());
        bytes.extend(command.unwrap_or_default().as_bytes());
        Ok(bytes)
    }

    pub(crate) fn decode(bytes: &[u8]) -> io::Result<Self> {
        let [op, generation @ .., width] = bytes.get(..10).ok_or_else(invalid)? else {
            return Err(invalid());
        };
        let generation = u64::from_le_bytes(generation.try_into().map_err(|_| invalid())?);
        let (name, command) = bytes[10..]
            .split_at_checked(*width as usize)
            .ok_or_else(invalid)?;
        let name = std::str::from_utf8(name).map_err(|_| invalid())?;
        if !valid_name(name) || command.len() > MAX_COMMAND {
            return Err(invalid());
        }
        match op {
            0 if generation == 0 && command.is_empty() => Ok(Self::View(name.into())),
            1 if generation != 0 => Ok(Self::Command(
                name.into(),
                generation,
                std::str::from_utf8(command).map_err(|_| invalid())?.into(),
            )),
            _ => Err(invalid()),
        }
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with(|c: char| c.is_ascii_digit() || c == '-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Status {
    Ok,
    Inactive,
    Stale,
    Error,
    Unknown = 4,
}

pub(crate) struct Reply {
    pub(crate) status: Status,
    pub(crate) generation: u64,
    pub(crate) text: String,
}

impl Reply {
    pub(crate) fn encode(self) -> Vec<u8> {
        let (status, text) = if self.text.len() <= MAX_FRAME - 9 {
            (self.status, self.text.as_str())
        } else {
            (Status::Error, "module view exceeds frame limit")
        };
        let mut bytes = Vec::with_capacity(9 + text.len());
        bytes.push(status as u8);
        bytes.extend(self.generation.to_le_bytes());
        bytes.extend(text.as_bytes());
        bytes
    }

    pub(crate) fn decode(bytes: &[u8]) -> io::Result<Self> {
        let Some((head, text)) = bytes.split_at_checked(9) else {
            return Err(invalid());
        };
        let status = match head[0] {
            0 => Status::Ok,
            1 => Status::Inactive,
            2 => Status::Stale,
            3 => Status::Error,
            4 => Status::Unknown,
            _ => return Err(invalid()),
        };
        let generation = u64::from_le_bytes(head[1..].try_into().map_err(|_| invalid())?);
        if (status == Status::Ok || status == Status::Stale) && generation == 0
            || matches!(status, Status::Inactive | Status::Unknown) && generation != 0
        {
            return Err(invalid());
        }
        Ok(Self {
            status,
            generation,
            text: std::str::from_utf8(text).map_err(|_| invalid())?.into(),
        })
    }
}

pub(crate) fn read(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut prefix = [0; 4];
    loop {
        match reader.read(&mut prefix[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    reader.read_exact(&mut prefix[1..])?;
    let size = u32::from_le_bytes(prefix) as usize;
    if !(1..=MAX_FRAME).contains(&size) {
        return Err(invalid());
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    Ok(Some(body))
}

pub(crate) fn write(writer: &mut impl Write, body: &[u8]) -> io::Result<()> {
    if !(1..=MAX_FRAME).contains(&body.len()) {
        return Err(invalid());
    }
    writer.write_all(&(body.len() as u32).to_le_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid module dev frame")
}
