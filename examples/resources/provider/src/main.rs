#![forbid(unsafe_code)]

use link_resources::ResourcesService;
use link_resources_provider::Engines;

fn main() -> link::Result<()> {
    link::serve(ResourcesService(Engines::default()))
}
