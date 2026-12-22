#![forbid(unsafe_code)]

use prebind_resources::ResourcesService;
use prebind_resources_provider::Engines;

fn main() -> prebind::Result<()> {
    prebind::serve(ResourcesService(Engines::default()))
}
