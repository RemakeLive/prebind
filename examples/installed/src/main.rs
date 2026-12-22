#![forbid(unsafe_code)]

use std::path::Path;
use std::time::Duration;

prebind::import!(catalog);

fn main() -> prebind::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let providers = catalog::installed(root)?;
    let mut api = providers.resolve::<catalog::CatalogClient>(Duration::from_secs(5))?;
    assert_eq!(api.text_upper("Straße".into())?, "STRASSE");
    assert_eq!(api.bytes_reverse(vec![0, 255].into())?.as_ref(), &[255, 0]);
    println!("installed catalog: STRASSE");
    Ok(())
}
