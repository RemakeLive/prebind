#![forbid(unsafe_code)]

use prebind_typed_example::{PortableProvider, PortableService};

fn main() -> prebind::Result<()> {
    prebind::serve(PortableService(PortableProvider::default()))
}
