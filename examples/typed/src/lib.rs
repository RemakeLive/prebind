#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io;

use link::{data, library, LinkType, Result};

#[data]
#[derive(Debug, Eq, PartialEq)]
pub enum State {
    Online,
    Offline,
}

#[derive(Debug, Eq, PartialEq, LinkType, link::serde::Serialize, link::serde::Deserialize)]
#[serde(crate = "::link::serde")]
pub struct Info {
    pub name: String,
    pub active: bool,
}

#[library(name = "sample", version = 1)]
pub trait Sample {
    fn double(&mut self, n: u64) -> Result<u64>;
    fn title(&mut self, text: String) -> Result<String>;
    fn info(&mut self) -> Result<Info>;
    fn statuses(&mut self, groups: BTreeMap<String, Vec<Option<State>>>) -> Result<()>;
}

pub struct Example;

impl Sample for Example {
    fn double(&mut self, n: u64) -> Result<u64> {
        n.checked_mul(2).ok_or_else(|| io::Error::other("overflow"))
    }

    fn title(&mut self, text: String) -> Result<String> {
        Ok(text.to_uppercase())
    }

    fn info(&mut self) -> Result<Info> {
        Ok(Info {
            name: "example".into(),
            active: true,
        })
    }

    fn statuses(&mut self, _: BTreeMap<String, Vec<Option<State>>>) -> Result<()> {
        Ok(())
    }
}
