// Temporary CI diagnostic: discriminate why pages never acknowledge renders
// on the windows-latest runner. Remove after the webview smoke is green.
#![forbid(unsafe_code)]

use std::io;
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::{WebView, WebViewBuilder};

const INIT: &str = r#"window.ipc?.postMessage?.('init:document-created');"#;

fn main() -> io::Result<()> {
    let mut events = EventLoopBuilder::<String>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("probe")
        .with_inner_size(LogicalSize::new(320.0, 200.0))
        .build(&events)
        .map_err(io::Error::other)?;
    let proxy = events.create_proxy();
    let builder = WebViewBuilder::new()
        .with_initialization_script(INIT)
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(format!("ipc:{}", request.body()));
        });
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
    let webview = webview.map_err(io::Error::other)?;
    println!("probe: webview built");
    run(&mut events, webview)
}

fn evaluate(view: &WebView, proxy: &EventLoopProxy<String>, label: &'static str, js: &str) {
    let proxy = proxy.clone();
    if let Err(error) = view.evaluate_script_with_callback(js, move |result| {
        let _ = proxy.send_event(format!("eval:{label}:{result}"));
    }) {
        println!("probe-event: eval:{label} failed to dispatch: {error}");
    }
}

fn run(events: &mut tao::event_loop::EventLoop<String>, webview: WebView) -> io::Result<()> {
    let proxy = events.create_proxy();
    let html1 = "<!doctype html><meta name=\"prebind-revision\" content=\"1\"><script>\
        try { window.chrome?.webview?.postMessage('raw-inline'); } catch (e) {}\
        try { window.ipc?.postMessage?.('shim-inline'); } catch (e) {}\
        </script>body";
    webview.load_html(html1).map_err(io::Error::other)?;
    let phase = std::cell::Cell::new(0u32);
    let start = Instant::now();
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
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
        let elapsed = start.elapsed();
        if phase.get() == 0 && elapsed > Duration::from_secs(2) {
            phase.set(1);
            evaluate(
                &webview,
                &proxy,
                "inspect",
                "String(document.readyState) + '|ipc:' + typeof window.ipc + '|chrome:' + typeof (window.chrome && window.chrome.webview) + '|rev:' + String(document.querySelector('meta[name=\"prebind-revision\"]')?.content)",
            );
        }
        if elapsed > Duration::from_secs(8) {
            println!("probe: done");
            *flow = ControlFlow::Exit;
        }
    });
    Ok(())
}
