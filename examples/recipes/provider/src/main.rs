#![forbid(unsafe_code)]

use link_studio_provider::{Adapter, StudioService};

fn main() -> link::Result<()> {
    link::serve(StudioService(Adapter::default()))
}
