use std::fmt::Write;

use prebind::Result;

use crate::{
    dashboard::{Dashboard, TOOLS},
    local::FilePreview,
    LiveSession,
};

const BRIDGE_PAGE: &str = include_str!("../../webview/app/index.html");
const ACTION_BRIDGE: &str = r#"
const submit = (name, value) => {
  const revision = document.querySelector('meta[name="prebind-revision"]')?.content;
  if (revision && new TextEncoder().encode(value).length <= 8192)
    window.ipc.postMessage(`action:${revision}:${name}:${value}`);
};
document.querySelectorAll('button[data-action]').forEach(button =>
  button.addEventListener('click', () => submit(button.dataset.action, button.dataset.value || '')));
document.querySelectorAll('form[data-action]').forEach(form => form.addEventListener('submit', event => {
  event.preventDefault();
  submit(form.dataset.action, Array.from(new FormData(form).values()).join(','));
}));
const connected = window.linkConsole.connected;
window.linkConsole.connected = count => {
  connected(count);
  const smoke = document.body.dataset.smoke;
  if (smoke) setTimeout(() => document.getElementById(smoke)?.click(), 100);
};
"#;

fn bridge() -> Result<&'static str> {
    BRIDGE_PAGE
        .split_once("<script nonce=\"local-console\">")
        .and_then(|(_, html)| html.split_once("</script>"))
        .map(|(script, _)| script)
        .ok_or_else(|| std::io::Error::other("existing WebView bridge not found"))
}

const STYLE: &str = r#"
:root{color-scheme:dark;--bg:#101513;--surface:#18201c;--line:#314038;--text:#edf5ef;--lite:#acbdb2;--mint:#b9f586;--mono:"Liberation Mono",monospace;font:14px system-ui,sans-serif}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--text)}
button,input,textarea{font:inherit}button{cursor:pointer;color:var(--text);background:#212d25;border:1px solid #3b4d41;border-radius:7px;padding:9px 12px;font-weight:650;text-align:left}
button:hover{border-color:var(--mint)}button:disabled{opacity:.48;cursor:default}button:focus-visible,input:focus-visible,textarea:focus-visible,audio:focus-visible{outline:2px solid var(--mint);outline-offset:3px}
button.primary{background:var(--mint);border-color:var(--mint);color:#17231a}
header{display:flex;align-items:center;justify-content:space-between;gap:12px;padding:12px 22px;border-bottom:1px solid var(--line);min-height:62px;background:#141c17}
.brand,.toolbar{display:flex;align-items:center;gap:9px;flex-wrap:wrap}.brand{font-weight:800;font-size:17px}.mark{display:grid;place-items:center;background:var(--mint);color:#16241b;width:29px;height:29px;border-radius:8px;font-weight:950}
.eyebrow,.chip,.small{font:11px var(--mono);letter-spacing:.05em}.eyebrow{text-transform:uppercase;color:var(--mint)}.chip{display:inline-block;background:#25372b;color:var(--mint);padding:5px 8px;border-radius:4px}.small,p,th,dt{color:var(--lite)}.connected{color:var(--mint)}
.layout{display:grid;grid-template-columns:205px minmax(0,1fr);min-height:calc(100vh - 62px)}aside{padding:22px 13px 16px;background:#121915;border-right:1px solid var(--line)}aside .eyebrow{margin:0 9px 12px}nav{display:grid;gap:4px}nav button{border-color:transparent;background:transparent;font-size:13px;width:100%;white-space:nowrap}nav button[aria-current=page]{background:#253a2a;color:var(--mint);border-color:#476447}
nav span{display:inline-block;width:28px;color:var(--lite);font:11px var(--mono)}
main{width:min(1210px,100%);padding:24px 28px;min-width:0;background:radial-gradient(ellipse at 70% -45%,#243b2f,transparent 72%)}
h1{font-size:clamp(28px,5vw,44px);letter-spacing:-.06em;margin:5px 0 4px;line-height:1.1}h2{font-size:16px;margin:0 0 10px}p{margin:5px 0 12px;line-height:1.5}
.notice{min-height:35px;margin:15px 0;padding:8px 10px;border-left:2px solid #689c6f;background:#1d2a21;color:#d3e4d8}.notice.error{border-color:#fa9e95;color:#ffc0b7;background:#2c201e}
.columns{display:grid;grid-template-columns:minmax(0,1.45fr) minmax(0,1fr);gap:12px}.card{min-width:0;border:1px solid var(--line);background:var(--surface);border-radius:11px;padding:15px;margin-bottom:12px}.bar{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap}.bar h2{margin:0}
.canvas{display:grid;place-items:center;min-height:220px;margin:12px 0;background-color:#111714;background-image:repeating-conic-gradient(#1b2820 0% 25%,transparent 0% 50%);background-size:22px 22px;border-radius:7px}.canvas img{max-width:95%;max-height:270px;object-fit:contain}
label{display:grid;gap:4px;color:var(--lite);font-size:12px}input,textarea{min-width:0;background:#0f1711;color:var(--text);border:1px solid #415347;border-radius:6px;padding:8px}input[type=number]{width:84px}textarea{width:100%;min-height:220px;font:13px var(--mono);margin:0 0 10px;resize:vertical}
form{margin:0 0 10px}.fields{display:flex;align-items:end;gap:8px;flex-wrap:wrap;margin:10px 0}.scroll{overflow-x:auto}table{border-collapse:collapse;width:100%;font:12px var(--mono);text-align:left}th,td{padding:8px;white-space:nowrap;border-bottom:1px solid var(--line)}td button{padding:5px 8px}dl{display:grid;grid-template-columns:1fr 1fr;gap:8px;margin:10px 0}dd{margin:0;font-family:var(--mono);overflow-wrap:anywhere}
pre{padding:11px;max-height:370px;overflow:auto;background:#111713;border-radius:7px;white-space:pre-wrap;overflow-wrap:anywhere;font:12px/1.5 var(--mono)}
.list{display:grid;gap:5px}.list button{overflow-wrap:anywhere}.meter{color:var(--mint);font-size:28px;letter-spacing:-.03em;font-weight:770}audio{width:100%;margin-top:12px}footer{margin:18px 0 0;gap:10px;display:flex;justify-content:space-between;flex-wrap:wrap}svg[hidden]{display:none}
@media(max-width:900px){.layout{grid-template-columns:168px minmax(0,1fr)}main{padding:20px}.columns{grid-template-columns:1fr}}
@media(max-width:610px){header{padding:9px 12px}.layout{display:block}aside{padding:9px;border-right:0;border-bottom:1px solid var(--line)}aside .eyebrow{display:none}nav{display:flex;overflow:auto;padding:4px;gap:4px}nav button{width:auto}main{padding:15px 12px}}
"#;

pub fn render(d: &Dashboard, live: Option<&LiveSession>, smoke: Option<&str>) -> Result<String> {
    let (_, title, description) = TOOLS[d.active];
    let mode = if cfg!(feature = "direct") {
        "Direct Rust"
    } else {
        "Pinned IPC"
    };
    let mut html = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Prebind Studio</title><style>{STYLE}</style><body data-smoke="{}">
<header><div class="brand"><span class="mark" aria-hidden="true">L</span>Prebind Studio <span class="chip">{mode}</span></div>
<div class="toolbar"><span id="status" class="small"><span id="connection">Connecting</span></span><button id="ping" type="button" disabled>Run alternate size</button><button id="close" type="button">Close</button></div></header>
<div class="layout"><aside><div class="eyebrow">Workspace tools</div><nav aria-label="Studio tools">"#,
        escape(smoke.unwrap_or_default())
    );
    for (index, (name, label, _)) in TOOLS.iter().enumerate() {
        let current = if index == d.active {
            " aria-current=\"page\""
        } else {
            ""
        };
        write!(html, r#"<button id="nav-{name}" type="button" data-action="navigate" data-value="{name}"{current}><span aria-hidden="true">{:02}</span>{label}</button>"#, index + 1).unwrap();
    }
    write!(html, "</nav></aside><main><div class=\"eyebrow\">Local workbench / {:02}</div><h1>{title}</h1><p>{description}</p><div class=\"notice{}\" role=\"status\">{}</div>", d.active + 1, if d.error { " error" } else { "" }, escape(&d.message)).unwrap();
    match d.active {
        0 => image(&mut html, d, smoke),
        1 => database(&mut html, d),
        2 => http(&mut html, d),
        3 => json(&mut html, d),
        4 => files(&mut html, d),
        5 => media(&mut html, d),
        6 => providers(&mut html, d),
        7 => contracts(&mut html, d),
        8 => runtime(&mut html, d),
        9 => live_panel(&mut html, live),
        _ => unreachable!(),
    }
    write!(html, r#"<footer class="small"><span>LOCAL ONLY · TYPED PROTOCOL 2</span><span><span id="reaction">Waiting for bridge</span> · Ping <output id="count">00</output></span><svg hidden aria-hidden="true" width="0" height="0"><polyline id="trace"/></svg></footer></main></div><script>{}{ACTION_BRIDGE}</script></body></html>"#, bridge()?).unwrap();
    Ok(html)
}

fn button(id: &str, action: &str, value: &str, label: &str) -> String {
    format!(
        r#"<button id="{id}" type="button" data-action="{action}" data-value="{}">{label}</button>"#,
        escape(value)
    )
}

fn image(html: &mut String, d: &Dashboard, smoke: Option<&str>) {
    let r = &d.preview.report;
    let filename = escape(&r.name);
    let pixels = if d.preview.png.len() <= 128 * 1024 {
        format!(
            r#"<img alt="Processed preview of {filename}" src="data:image/png;base64,{}">"#,
            base64_simd::STANDARD.encode_to_string(d.preview.png.as_ref())
        )
    } else {
        "<p>Rendered PNG exceeds the inline preview limit. Export is still available.</p>".into()
    };
    let blur = if smoke == Some("image-apply") {
        3.0
    } else {
        d.blur
    };
    let export = if d.exported {
        "<button disabled>Export written</button>".into()
    } else if d.export.is_some() {
        button("image-export", "image-export", "", "Export PNG.gz")
    } else {
        "<button disabled>Export needs --export</button>".into()
    };
    write!(html, r#"<div class="columns"><section class="card"><div class="bar"><h2>Processed preview</h2><span class="chip">PNG · {} × {}</span></div>
<div class="canvas">{pixels}</div><strong>{filename}</strong> <span class="small">· {} B source</span></section>
<section class="card"><h2>Edit settings</h2><p>Fit within the requested size, preserving aspect ratio.</p>
<form data-action="image-apply"><div class="fields"><label>Max width<input required name="width" type="number" min="16" max="384" value="{}"></label>
<label>Max height<input required name="height" type="number" min="16" max="384" value="{}"></label>
<label>Blur σ<input required name="blur" type="number" min="0" max="3" step="0.25" value="{blur}"></label></div>
<button id="image-apply" class="primary" type="submit">Apply changes</button></form>
<dl><dt>PNG</dt><dd>{} B</dd><dt>gzip</dt><dd>{} B</dd><dt>History runs</dt><dd>{}</dd></dl>{export}</section></div>"#,
        r.width, r.height, r.input_bytes, d.profile.width, d.profile.height, r.png_bytes, r.gzip_bytes, r.history_rows).unwrap();
}

fn filter(html: &mut String, action: &str, field: &str, value: &str, label: &str) {
    write!(html, r#"<form class="fields" data-action="{action}"><label>{label}<input name="{field}" maxlength="128" value="{}"></label><button id="{action}" type="submit">Filter</button></form>"#, escape(value)).unwrap();
}

fn database(html: &mut String, d: &Dashboard) {
    html.push_str("<section class=\"card\"><h2>Recent matching runs</h2>");
    filter(
        html,
        "db-filter",
        "filename",
        &d.filter,
        "Filter by source filename",
    );
    html.push_str("<div class=\"scroll\"><table><thead><tr><th>Run</th><th>Source</th><th>Output size</th><th>PNG</th><th>gzip</th></tr></thead><tbody>");
    for row in &d.history {
        let id = row.id;
        write!(
            html,
            "<tr><td>{}</td><td>{}</td><td>{} × {}</td><td>{} B</td><td>{} B</td></tr>",
            button(
                &format!("row-{id}"),
                "db-detail",
                &id.to_string(),
                &format!("Run #{id}")
            ),
            escape(&row.name),
            row.width,
            row.height,
            row.png,
            row.gzip
        )
        .unwrap();
    }
    html.push_str("</tbody></table></div></section>");
    if let Some(row) = d.history.iter().find(|row| Some(row.id) == d.row) {
        write!(html, "<section class=\"card\"><h2>Run #{} · {}</h2><p>{} × {} · {} bytes PNG · {} bytes gzip</p></section>", row.id, escape(&row.name), row.width, row.height, row.png, row.gzip).unwrap();
    }
}

fn http(html: &mut String, d: &Dashboard) {
    write!(html, "<section class=\"card\"><div class=\"bar\"><h2>Studio metadata fixture</h2>{}</div><p>Only the built-in GET /studio-metadata route is available.</p></section>", button("http-refresh", "http-refresh", "", "Send loopback GET")).unwrap();
    if let Some((url, value)) = &d.http {
        write!(html, r#"<div class="columns"><section class="card"><h2>Request</h2><pre>GET {}
HTTP/1.1</pre></section><section class="card"><h2>Response · 200 OK</h2><pre>Content-Type: application/json

{}</pre></section></div>"#, escape(url), escape(value)).unwrap();
    }
}

fn json(html: &mut String, d: &Dashboard) {
    write!(html, r#"<section class="card"><form data-action="json-pretty"><label>JSON document (8 KiB max)<textarea name="json" maxlength="8192" spellcheck="false">{}</textarea></label><button id="json-pretty" class="primary" type="submit">Validate and format</button></form></section>"#, escape(&d.json)).unwrap();
}

fn files(html: &mut String, d: &Dashboard) {
    html.push_str("<div class=\"columns\"><section class=\"card\"><h2>Authorized files</h2><div class=\"list\">");
    if let Some(files) = &d.files {
        for (index, name) in files.names.iter().enumerate() {
            html.push_str(&button(
                &format!("file-{index}"),
                "file-preview",
                &index.to_string(),
                &escape(name),
            ));
        }
        if files.names.is_empty() {
            html.push_str("<p>No previewable regular children found.</p>");
        }
    } else {
        html.push_str("<p>Launch with <code>--files DIR</code> to authorize a directory.</p>");
    }
    html.push_str("</div></section><section class=\"card\"><h2>Preview</h2>");
    match d.file.as_ref().map(|(_, preview)| preview) {
        Some(FilePreview::Text(text)) => write!(html, "<pre>{}</pre>", escape(text)).unwrap(),
        Some(FilePreview::Png(image)) => write!(html, r#"<div class="canvas"><img src="data:image/png;base64,{image}" alt="Selected local PNG"></div>"#).unwrap(),
        None => html.push_str("<p>Choose a file to view its contents.</p>"),
    }
    html.push_str("</section></div>");
}

fn media(html: &mut String, d: &Dashboard) {
    let audio = &d.audio;
    write!(html, r#"<section class="card"><h2>{}</h2><div class="meter">{} ms</div><dl><dt>Sample rate</dt><dd>{} Hz</dd><dt>Channels</dt><dd>{}</dd><dt>Encoding</dt><dd>PCM 16-bit</dd></dl><audio aria-label="Play or pause local WAV" controls preload="metadata" src="data:audio/wav;base64,{}"></audio></section>"#, audio.label, audio.ms, audio.rate, audio.channels, audio.data).unwrap();
}

fn providers(html: &mut String, d: &Dashboard) {
    write!(
        html,
        "<p>{}</p>",
        button(
            "providers-refresh",
            "refresh",
            "",
            "Refresh provider status"
        )
    )
    .unwrap();
    for provider in &d.views {
        let name = escape(&provider.contract.name);
        let state = if provider.direct {
            "In process"
        } else if provider.pid.is_some() {
            "Connected"
        } else {
            "Exited or unreachable"
        };
        write!(html, "<section class=\"card\"><div class=\"bar\"><h2>{name} v{}</h2><span class=\"chip\">{state}</span></div><dl><dt>Child PID</dt><dd>{}</dd><dt>Methods</dt><dd>{}</dd></dl>",
            provider.contract.version, available(provider.pid), provider.contract.methods.len()).unwrap();
        let reconnect = name == "catalog" || (name == "studio" && d.can_reconnect);
        if !provider.direct && reconnect {
            html.push_str(&button(
                &format!("reconnect-{name}"),
                "provider-reconnect",
                &name,
                "Reconnect pinned session",
            ));
        }
        html.push_str("</section>");
    }
}

fn contracts(html: &mut String, d: &Dashboard) {
    html.push_str("<section class=\"card\">");
    filter(
        html,
        "contract-filter",
        "filter",
        &d.contract_filter,
        "Filter service, method or type",
    );
    let filter = d.contract_filter.to_lowercase();
    let mut shown = 0;
    for provider in &d.views {
        write!(
            html,
            "<h2>{} v{}</h2>",
            escape(&provider.contract.name),
            provider.contract.version
        )
        .unwrap();
        for method in &provider.contract.methods {
            let signature = prebind::serde_json::to_string(method).unwrap_or_default();
            if !signature.to_lowercase().contains(&filter)
                && !provider.contract.name.contains(&filter)
            {
                continue;
            }
            if shown >= 48 {
                break;
            }
            shown += 1;
            let summary = signature.chars().take(740).collect::<String>();
            write!(
                html,
                "<details><summary>{}</summary><pre>{}</pre></details>",
                escape(&method.name),
                escape(&summary)
            )
            .unwrap();
        }
    }
    if shown == 48 {
        html.push_str("<p>First 48 matching methods shown; narrow the filter to see others.</p>");
    }
    if shown == 0 {
        html.push_str("<p>No matching method signatures.</p>");
    }
    html.push_str("</section>");
}

fn available<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "N/A".into(), |value| value.to_string())
}

fn runtime(html: &mut String, d: &Dashboard) {
    write!(
        html,
        "<p>{} · Recent latency averages the last 32 calls. Calls are synchronous per session.</p>",
        button("runtime-refresh", "refresh", "", "Refresh counters")
    )
    .unwrap();
    for provider in &d.views {
        write!(html, "<section class=\"card\"><h2>{}</h2><dl><dt>Child PID</dt><dd>{}</dd><dt>RSS (KiB)</dt><dd>{}</dd><dt>Completed</dt><dd>{}</dd><dt>Failed</dt><dd>{}</dd><dt>In flight</dt><dd>{}</dd><dt>Request bytes</dt><dd>{}</dd><dt>Response bytes</dt><dd>{}</dd><dt>Recent mean (µs)</dt><dd>{}</dd><dt>Pending queue</dt><dd>N/A</dd></dl></section>",
            escape(&provider.contract.name), available(provider.pid), available(provider.rss_kib),
            available(provider.metrics.map(|m| m.completed)), available(provider.metrics.map(|m| m.failed)),
            available(provider.metrics.map(|m| m.in_flight)), available(provider.metrics.map(|m| m.request_bytes)),
            available(provider.metrics.map(|m| m.response_bytes)), available(provider.metrics.and_then(|m| m.recent_mean_us))).unwrap();
    }
}

fn live_panel(html: &mut String, live: Option<&LiveSession>) {
    html.push_str("<section class=\"card\"><h2>Live counter</h2>");
    if let Some(live) = live {
        write!(html, "<div class=\"meter\">{}</div><dl><dt>Generation</dt><dd>{}</dd><dt>Wire version</dt><dd>{}</dd><dt>Migrations</dt><dd>{}</dd><dt>Rows preserved at last reload</dt><dd>{}</dd></dl>{}",
            escape(&live.banner), live.generation, live.version, live.migrations,
            available(live.rows), button("live-reload", "live-reload", "", "Reload pinned module")).unwrap();
    } else {
        html.push_str("<p>Start Studio with <code>--live</code> and explicit v1/v2 pins.</p>");
    }
    html.push_str("</section>");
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
    fn bridge_transmits_only_form_actions_and_escapes_content() {
        assert_eq!(
            escape(r#"<script>&"' file"#),
            "&lt;script&gt;&amp;&quot;&#39; file"
        );
        assert!(bridge()
            .unwrap()
            .contains(r#"byId("ping").addEventListener("click", () => send("ping"))"#));
        assert!(!ACTION_BRIDGE.contains("</script>"));
    }
}
