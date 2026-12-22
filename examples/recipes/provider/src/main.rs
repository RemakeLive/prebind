#![forbid(unsafe_code)]

use prebind_studio_provider::{Adapter, StudioService};

fn main() -> prebind::Result<()> {
    prebind::serve(StudioService(Adapter::default()))
}
