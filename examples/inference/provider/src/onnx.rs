use std::io::{self, ErrorKind};

use prebind::Result;

#[derive(Clone, Copy)]
enum Message {
    Model,
    Graph,
    Node,
    Function,
    Training,
    Attribute,
    Tensor,
    SparseTensor,
}

pub(super) fn self_contained(bytes: &[u8]) -> Result<()> {
    scan(bytes, Message::Model, 0)
}

fn scan(mut bytes: &[u8], message: Message, depth: u8) -> Result<()> {
    use Message::{Attribute, Function, Graph, Model, Node, SparseTensor, Tensor, Training};

    if depth > 64 {
        return Err(invalid());
    }
    let mut graph = false;
    let mut ir = false;
    while !bytes.is_empty() {
        let key = varint(&mut bytes)?;
        let field = key >> 3;
        let wire = key & 7;
        if field == 0 || field >= 1 << 29 {
            return Err(invalid());
        }
        let nested = match (message, field) {
            (Model, 1) => {
                if ir || wire != 0 || varint(&mut bytes)? == 0 {
                    return Err(invalid());
                }
                ir = true;
                continue;
            }
            (Model, 7) => {
                if graph {
                    return Err(invalid());
                }
                graph = true;
                Some(Graph)
            }
            (Model, 20) => Some(Training),
            (Model, 25) => Some(Function),
            (Graph, 1) | (Function, 7) => Some(Node),
            (Node, 5) | (Function, 11) => Some(Attribute),
            (Training, 1 | 2) | (Attribute, 6 | 11) => Some(Graph),
            (Graph, 5) | (Attribute, 5 | 10) | (SparseTensor, 1 | 2) => Some(Tensor),
            (Graph, 15) | (Attribute, 22 | 23) => Some(SparseTensor),
            (Tensor, 13) => return Err(external()),
            (Tensor, 14) => {
                if wire != 0 {
                    return Err(invalid());
                }
                if varint(&mut bytes)? != 0 {
                    return Err(external());
                }
                continue;
            }
            _ => None,
        };
        if let Some(nested) = nested {
            if wire != 2 {
                return Err(invalid());
            }
            scan(length_delimited(&mut bytes)?, nested, depth + 1)?;
        } else {
            match wire {
                0 => {
                    varint(&mut bytes)?;
                }
                1 => {
                    take(&mut bytes, 8)?;
                }
                2 => {
                    length_delimited(&mut bytes)?;
                }
                5 => {
                    take(&mut bytes, 4)?;
                }
                _ => return Err(invalid()),
            }
        }
    }
    if matches!(message, Model) && (!graph || !ir) {
        return Err(invalid());
    }
    Ok(())
}

fn varint(bytes: &mut &[u8]) -> Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let byte = take(bytes, 1)?[0];
        if shift == 63 && byte > 1 {
            return Err(invalid());
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    Err(invalid())
}

fn length_delimited<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8]> {
    let size = usize::try_from(varint(bytes)?).map_err(|_| invalid())?;
    take(bytes, size)
}

fn take<'a>(bytes: &mut &'a [u8], size: usize) -> Result<&'a [u8]> {
    let (data, rest) = bytes.split_at_checked(size).ok_or_else(invalid)?;
    *bytes = rest;
    Ok(data)
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid ONNX model")
}

fn external() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        "external ONNX tensor data is not allowed",
    )
}
