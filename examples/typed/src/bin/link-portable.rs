#![forbid(unsafe_code)]

use link_typed_example::{PortableProvider, PortableService};

fn main() -> link::Result<()> {
    link::serve(PortableService(PortableProvider::default()))
}
