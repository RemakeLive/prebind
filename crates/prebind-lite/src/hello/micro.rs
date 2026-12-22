use crate::{invalid, Result};

use super::{bounded, Object, Value};

const MAX_DEPTH: usize = 128;

pub(super) fn read(body: &[u8]) -> Result<Value> {
    bounded(body)?;
    let mut reader = Reader(body);
    let value = reader.value(0)?;
    reader.whitespace();
    if !reader.0.is_empty() {
        return Err(invalid("trailing handshake JSON"));
    }
    Ok(value)
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn next(&mut self) -> Result<u8> {
        let Some((&byte, rest)) = self.0.split_first() else {
            return Err(invalid("truncated handshake JSON"));
        };
        self.0 = rest;
        Ok(byte)
    }

    fn whitespace(&mut self) {
        while let [b' ' | b'\n' | b'\r' | b'\t', rest @ ..] = self.0 {
            self.0 = rest;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        self.whitespace();
        if let Some(rest) = self.0.strip_prefix(&[byte]) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        if self.eat(byte) {
            Ok(())
        } else {
            Err(invalid("unexpected handshake JSON token"))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value> {
        self.whitespace();
        match self.0.first() {
            Some(b'{' | b'[') if depth + 1 >= MAX_DEPTH => {
                Err(invalid("handshake JSON nesting limit exceeded"))
            }
            Some(b'{') => self.object(depth + 1).map(Value::Object),
            Some(b'[') => self.array(depth + 1).map(Value::Array),
            Some(b'"') => self.text().map(Value::Text),
            Some(b'0'..=b'9') => self.number().map(Value::Number),
            _ => {
                if let Some(rest) = self.0.strip_prefix(b"null") {
                    self.0 = rest;
                    Ok(Value::Null)
                } else {
                    Err(invalid("invalid handshake JSON value"))
                }
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Object> {
        self.expect(b'{')?;
        let mut result = Object::new();
        if self.eat(b'}') {
            return Ok(result);
        }
        loop {
            let key = self.text()?;
            self.expect(b':')?;
            if result.insert(key, self.value(depth)?).is_some() {
                return Err(invalid("duplicate JSON object key"));
            }
            if self.eat(b'}') {
                return Ok(result);
            }
            self.expect(b',')?;
        }
    }

    fn array(&mut self, depth: usize) -> Result<Vec<Value>> {
        self.expect(b'[')?;
        let mut result = Vec::new();
        if self.eat(b']') {
            return Ok(result);
        }
        loop {
            result.push(self.value(depth)?);
            if self.eat(b']') {
                return Ok(result);
            }
            self.expect(b',')?;
        }
    }

    fn text(&mut self) -> Result<String> {
        self.expect(b'"')?;
        let mut text = String::new();
        loop {
            let byte = match self.next()? {
                b'"' => return Ok(text),
                b'\\' => match self.next()? {
                    byte @ (b'"' | b'\\' | b'/') => byte,
                    b'u' => self.ascii_escape()?,
                    _ => return Err(invalid("invalid handshake JSON escape")),
                },
                byte @ b' '..=b'~' => byte,
                _ => return Err(invalid("expected printable ASCII handshake text")),
            };
            text.push(char::from(byte));
        }
    }

    fn ascii_escape(&mut self) -> Result<u8> {
        let mut value = 0_u16;
        for _ in 0..4 {
            let digit = char::from(self.next()?)
                .to_digit(16)
                .ok_or_else(|| invalid("invalid handshake Unicode escape"))?;
            value = (value << 4) | digit as u16;
        }
        if (0x20..=0x7e).contains(&value) {
            Ok(value as u8)
        } else {
            Err(invalid("expected printable ASCII handshake escape"))
        }
    }

    fn number(&mut self) -> Result<u32> {
        let mut value = u32::from(self.next()? - b'0');
        if value == 0 {
            if matches!(self.0.first(), Some(b'0'..=b'9')) {
                return Err(invalid("leading zero in handshake number"));
            }
            return Ok(0);
        }
        while let [digit @ b'0'..=b'9', rest @ ..] = self.0 {
            value = value
                .checked_mul(10)
                .and_then(|value| value.checked_add(u32::from(digit - b'0')))
                .ok_or_else(|| invalid("expected handshake u32"))?;
            self.0 = rest;
        }
        Ok(value)
    }
}
