use prebind::prelude::*;

prebind::import!();

fn main() -> Result<()> {
    let db = sqlite::with(|studio| studio.db_open(":memory:".into()))?;
    sqlite::with(|studio| {
        let rows = studio.db_query(db.clone(), "select 42".into(), vec![], 1)?;
        assert_eq!(rows, vec![vec![sqlite::Cell::Integer(42)]]);
        studio.db_close(db)
    })?;
    image::with(|studio| {
        let mut image = image::Image::load(studio, include_bytes!("sample.png").to_vec().into())?;
        image.resize(16, 12)?;
        let output = image.encode()?;
        assert_eq!(&output[16..24], &[0, 0, 0, 16, 0, 0, 0, 12]);
        image.close()
    })?;
    let mut view = webview::connect_with_timeout(std::time::Duration::from_secs(20))?;
    let id = view.open(webview::WindowOptions {
        title: "Prebind quickstart".into(),
        width: 640,
        height: 360,
    })?;
    let snapshot = view.render(
        id.clone(),
        "<h1>SQLite and image share one Studio session</h1>".into(),
        1,
    )?;
    assert_eq!(snapshot.revision, 1);
    view.close(id)?;
    println!("WebView, SQLite, image and shared Studio session passed");
    Ok(())
}
