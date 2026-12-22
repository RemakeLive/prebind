// Temporary CI diagnostic: discriminate why pages never acknowledge renders
// on the windows-latest runner. Remove after the webview smoke is green.
#![forbid(unsafe_code)]

use std::io;
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::{NewWindowResponse, WebViewBuilder};

const INIT: &str = r#"window.ipc?.postMessage?.('init:document-created');"#;
const PAGE_POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; media-src data:; base-uri 'none'; form-action 'none'";

fn main() -> io::Result<()> {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "plain".into());
    let use_nav = mode.contains("nav");
    let use_csp = mode.contains("csp");
    println!("probe: mode={mode} nav={use_nav} csp={use_csp}");
    let mut events = EventLoopBuilder::<String>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("probe")
        .with_inner_size(LogicalSize::new(320.0, 200.0))
        .build(&events)
        .map_err(io::Error::other)?;
    let proxy = events.create_proxy();
    let mut builder = WebViewBuilder::new()
        .with_initialization_script(INIT)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(format!("ipc:{}", request.body()));
        });
    if use_nav {
        builder = builder.with_navigation_handler(|url| {
            println!("probe-nav: {url}");
            url == "about:blank"
        });
    }
    let csp = if use_csp {
        format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{PAGE_POLICY}\">
<meta http-equiv=\"x-dns-prefetch-control\" content=\"off\">")
    } else {
        String::new()
    };
    let html = format!(
        "<!doctype html>{csp}<meta name=\"prebind-revision\" content=\"1\"><script>\
        try {{ window.chrome?.webview?.postMessage('raw-inline'); }} catch (e) {{}}\
        try {{ window.ipc?.postMessage?.('shim-inline'); }} catch (e) {{}}\
        </script>body"
    );
    let builder = builder.with_html(html);
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let container = window
            .default_vbox()
            .ok_or_else(|| io::Error::other("Tao GTK container unavailable"))?;
        builder.build_gtk(container)
    };
    #[cfg(target_os = "windows")]
    let webview = builder.build(&window);
    let _webview = webview.map_err(io::Error::other)?;
    println!("probe: webview built");
    let start = Instant::now();
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::Poll;
        if let Event::UserEvent(message) = &event {
            println!("probe-event: {message} at {:.1}s", start.elapsed().as_secs_f32());
        }
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = &event
        {
            *flow = ControlFlow::Exit;
        }
        if start.elapsed() > Duration::from_secs(6) {
            println!("probe: done");
            *flow = ControlFlow::Exit;
        }
    });
    Ok(())
}
