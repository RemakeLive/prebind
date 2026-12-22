#![forbid(unsafe_code)]

fn main() -> prebind::Result<()> {
    prebind::serve(prebind_catalog::CatalogService(
        prebind_common::Common::default(),
    ))
}
