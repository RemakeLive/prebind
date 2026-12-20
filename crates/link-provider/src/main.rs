#![forbid(unsafe_code)]

fn main() -> link::Result<()> {
    link::serve(link_catalog::CatalogService(link_common::Common::default()))
}
