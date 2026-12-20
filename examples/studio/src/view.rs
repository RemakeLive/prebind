use std::fmt::Write;
use std::io;

use crate::pipeline::Preview;

const WEBVIEW_PAGE: &str = include_str!("../../webview/app/index.html");

fn bridge() -> io::Result<&'static str> {
    let (_, script) = WEBVIEW_PAGE
        .split_once("<script nonce=\"local-console\">")
        .ok_or_else(|| io::Error::other("existing WebView bridge not found"))?;
    script
        .split_once("</script>")
        .map(|(body, _)| body)
        .ok_or_else(|| io::Error::other("existing WebView bridge not terminated"))
}

pub fn render(preview: &Preview, live: Option<&str>) -> io::Result<String> {
    let report = &preview.report;
    let filename = escape(&report.name);
    let dims = format!("{} × {}", report.width, report.height);
    let image = base64_simd::STANDARD.encode_to_string(preview.png.as_ref());
    let max = report.gzip_bytes.max(report.png_bytes).max(1);
    let png_width = report.png_bytes * 100 / max;
    let gzip_width = report.gzip_bytes * 100 / max;
    let delta = 100.0 * (report.png_bytes as f64 - report.gzip_bytes as f64)
        / report.png_bytes.max(1) as f64;
    let savings = if delta >= 0.0 {
        format!("{delta:.1}% smaller")
    } else {
        format!("{:.1}% larger", -delta)
    };
    let mode = if cfg!(feature = "direct") {
        "Direct Rust"
    } else {
        "Pinned IPC"
    };
    let banner = live.map_or_else(|| "SQLite session connected".to_owned(), escape);
    let script = bridge()?;
    let mut rows = String::new();
    for run in &preview.history {
        let name = escape(&run.name);
        write!(rows, "<tr><td>#{:03}</td><td class=\"filename\">{name}</td><td>{} × {}</td><td>{} B</td><td>{} B</td></tr>", run.id, run.width, run.height, run.png, run.gzip).unwrap();
    }
    let input = report.input_bytes;
    let png = report.png_bytes;
    let gzip = report.gzip_bytes;
    let total = report.history_rows;
    Ok(format!(
        r#"<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Link Studio</title>
<style>
  :root {{ color-scheme: dark; --ink:#101514; --paper:#eaf3eb; --muted:#a3b7ab; --line:#33433b; --panel:#19211d; --mint:#b9f586;
    --mono:"Cascadia Mono","Liberation Mono",monospace; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; color:var(--paper); background:radial-gradient(ellipse at 76% -40%,#293d30,transparent 72%),var(--ink); font:14px system-ui,sans-serif; }}
  main {{ width:min(1160px,calc(100% - 64px)); margin:auto; }}
  header {{ height:60px; border-bottom:1px solid var(--line); display:flex; align-items:center; justify-content:space-between; gap:14px; }}
  .brand {{ display:flex; align-items:center; gap:11px; font-weight:750; font-size:15px; letter-spacing:.02em; }}
  .mark {{ display:grid; place-items:center; width:25px; height:25px; border-radius:6px; background:var(--mint); color:#112218; font:950 16px system-ui; }}
  .system {{ display:flex; align-items:center; gap:14px; }}
  .chip,.label,.small {{ font:11px var(--mono); letter-spacing:.08em; text-transform:uppercase; }}
  .chip {{ color:var(--mint); background:#243629; padding:6px 9px; border-radius:4px; white-space:nowrap; }}
  .small,.label {{ color:var(--muted); }}
  .status.connected {{ color:var(--mint); }}
  .status.connected::before {{ content:""; display:inline-block; width:6px; height:6px; margin-right:7px; border-radius:50%; background:var(--mint); }}
  .title {{ padding:26px 0 20px; display:flex; align-items:end; justify-content:space-between; gap:12px; }}
  h1 {{ margin:4px 0 6px; font-size:clamp(30px,5vw,54px); line-height:1; letter-spacing:-.065em; }}
  p {{ margin:0; color:var(--muted); }}
  .buttons {{ display:flex; gap:8px; flex-wrap:wrap; }}
  button {{ border:1px solid var(--line); color:var(--paper); background:#202a24; cursor:pointer; padding:10px 15px; border-radius:6px; font:700 13px system-ui; }}
  button:focus-visible {{ outline:2px solid var(--paper); outline-offset:3px; }}
  button:hover {{ border-color:var(--mint); }}
  #ping {{ color:#112218; background:var(--mint); border-color:var(--mint); }}
  #ping:disabled {{ opacity:.55; cursor:wait; }}
  .grid {{ display:grid; grid-template-columns:minmax(0,1.65fr) minmax(0,1fr); gap:16px; }}
  .card {{ border:1px solid var(--line); border-radius:11px; background:var(--panel); overflow:hidden; }}
  .head,.foot {{ padding:12px 16px; display:flex; align-items:center; justify-content:space-between; gap:10px; }}
  .head {{ border-bottom:1px solid var(--line); }}
  .foot {{ border-top:1px solid var(--line); }}
  .card h2 {{ font-size:14px; margin:0; }}
  .canvas {{ height:244px; display:grid; place-items:center; padding:16px; background-color:#111714;
    background-image:linear-gradient(45deg,#1a241e 25%,transparent 25%,transparent 75%,#1a241e 75%),linear-gradient(45deg,#1a241e 25%,transparent 25%,transparent 75%,#1a241e 75%); background-size:24px 24px; background-position:0 0,12px 12px; }}
  .canvas img {{ width:min(100%,310px); height:100%; object-fit:contain; filter:drop-shadow(0 9px 18px #060a08aa); }}
  .filename {{ white-space:nowrap; max-width:24ch; overflow:hidden; text-overflow:ellipsis; }}
  .metrics {{ padding:16px; }}
  .metrics h3 {{ margin:3px 0 12px; color:var(--mint); font-size:29px; letter-spacing:-.045em; }}
  .measure {{ display:flex; justify-content:space-between; gap:10px; margin:8px 0 4px; font:12px var(--mono); }}
  .track {{ background:#2b3830; height:5px; border-radius:3px; overflow:hidden; }}
  .track i {{ display:block; background:#7d9f8c; height:100%; }}
  .track.gzip i {{ background:var(--mint); }}
  .checks {{ display:grid; grid-template-columns:1fr 1fr; gap:8px; border-top:1px solid var(--line); margin-top:16px; padding-top:12px; }}
  .checks b {{ display:block; font-size:12px; margin-top:4px; }}
  .history {{ margin-top:16px; }}
  .table-wrap {{ overflow-x:auto; }}
  table {{ border-collapse:collapse; width:100%; font:12px var(--mono); text-align:left; }}
  th,td {{ padding:7px 16px; white-space:nowrap; }}
  th {{ color:var(--muted); font-weight:normal; }}
  tbody tr {{ border-top:1px solid var(--line); }}
  tbody tr:first-child {{ color:var(--mint); }}
  footer {{ min-height:43px; display:flex; align-items:center; justify-content:space-between; gap:12px; }}
  @media(max-width:720px) {{ main {{ width:calc(100% - 28px); }} .grid {{ grid-template-columns:1fr; }} .title {{ align-items:start; flex-direction:column; }} .canvas {{ height:200px; }} .system {{ gap:7px; }} }}
</style>
<main>
  <header><div class="brand"><span class="mark" aria-hidden="true">L</span> LINK STUDIO</div>
    <div class="system"><span class="chip">{mode}</span><span id="status" class="status small"><span id="connection">Connecting</span></span></div></header>
  <section class="title"><div><div class="small">Workspace / 01</div><h1>Image workbench</h1>
    <p>Resize a local PNG, verify compression, and keep a typed run history.</p></div>
    <div class="buttons"><button id="ping" type="button" disabled>Run alternate size &nbsp;↗</button><button id="close" type="button">Close</button></div></section>
  <div class="grid">
    <section class="card"><div class="head"><h2>Processed preview</h2><span class="chip">PNG · {dims}</span></div>
      <div class="canvas"><img src="data:image/png;base64,{image}" alt="Processed preview of {filename}"></div>
      <div class="foot"><strong class="filename">{filename}</strong><span class="small">{input} B source</span></div></section>
    <section class="card"><div class="head"><h2>Compression pass</h2><span class="small">gzip / verified</span></div>
      <div class="metrics"><div class="small">Encoded payload</div><h3>{savings}</h3>
        <div class="measure"><span>PNG output</span><span>{png} B</span></div><div class="track"><i style="width:{png_width}%"></i></div>
        <div class="measure"><span>gzip archive</span><span>{gzip} B</span></div><div class="track gzip"><i style="width:{gzip_width}%"></i></div>
        <div class="checks"><div><span class="small">Metadata</span><b>Loopback JSON ✓</b></div>
          <div><span class="small">Integrity</span><b>Byte-for-byte ✓</b></div></div>
      </div><div class="foot"><span id="reaction" class="small" role="status">Waiting for the bridge</span>
      <span class="small">Ping <output id="count">00</output></span><svg hidden aria-hidden="true" width="0" height="0"><polyline id="trace"/></svg></div></section>
  </div>
  <section class="card history"><div class="head"><h2>SQLite history</h2><span class="chip">{total} runs</span></div>
    <div class="table-wrap"><table><thead><tr><th>Run</th><th>Source</th><th>Size</th><th>PNG</th><th>gzip</th></tr></thead><tbody>{rows}</tbody></table></div></section>
  <footer class="small"><span>{banner}</span><span>Local only · Typed protocol 2</span></footer>
</main>
<script nonce="local-console">{script}</script>
</html>"#
    ))
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_can_use_only_the_existing_bridge_and_escapes_external_values() {
        assert_eq!(
            escape(r#"<script>&"' file"#),
            "&lt;script&gt;&amp;&quot;&#39; file"
        );
        let bridge = bridge().unwrap();
        assert!(bridge.contains(r#"byId("ping").addEventListener("click", () => send("ping"))"#));
        assert!(!bridge.contains("</script>"));
    }
}
