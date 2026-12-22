use std::path::PathBuf;

use prebind::Result;
use prebind_webview::Action;

use crate::{
    backend::{self, ProviderStatus},
    local::{Audio, FilePreview, Files},
    pipeline::{self, input, History, Input, Metadata, Preview, Profile},
    LiveSession, StudioApp,
};

pub const TOOLS: [(&str, &str, &str); 10] = [
    (
        "image",
        "Image editor",
        "Resize, blur and verify a local PNG.",
    ),
    (
        "database",
        "Database history",
        "Read-only, parameterized views of this workspace’s SQLite runs.",
    ),
    (
        "http",
        "HTTP inspector",
        "Inspect a real request against an ephemeral loopback fixture.",
    ),
    (
        "json",
        "JSON formatter",
        "Edit, validate and pretty-print JSON locally.",
    ),
    (
        "files",
        "File explorer",
        "Read-only previews from an explicit directory.",
    ),
    (
        "media",
        "Media player",
        "Play a bounded local WAV. Nothing streams from the network.",
    ),
    (
        "providers",
        "Provider manager",
        "See the providers in use and reconnect eligible sessions.",
    ),
    (
        "contracts",
        "Contract explorer",
        "Explore the negotiated methods and wire types.",
    ),
    (
        "runtime",
        "Runtime monitor",
        "Inspect actual protocol traffic and recent call latency.",
    ),
    (
        "live",
        "Live inspector",
        "Observe and migrate the explicitly pinned live module.",
    ),
];

pub struct Dashboard {
    pub active: usize,
    pub preview: Preview,
    pub profile: Profile,
    pub blur: f32,
    pub export: Option<PathBuf>,
    pub exported: bool,
    pub message: String,
    pub error: bool,
    pub files: Option<Files>,
    pub file: Option<(usize, FilePreview)>,
    pub audio: Audio,
    pub views: Vec<ProviderStatus>,
    pub can_reconnect: bool,
    pub history: Vec<History>,
    pub row: Option<u64>,
    pub filter: String,
    pub contract_filter: String,
    pub json: String,
    pub http: Option<(String, String)>,
}

impl Dashboard {
    pub fn new(
        preview: Preview,
        files: Option<Files>,
        audio: Audio,
        export: Option<PathBuf>,
    ) -> Self {
        Self {
            active: 0,
            preview,
            profile: pipeline::preset(0),
            blur: 0.0,
            export,
            exported: false,
            message: "Workspace ready".into(),
            error: false,
            files,
            file: None,
            audio,
            views: Vec::new(),
            can_reconnect: false,
            history: Vec::new(),
            row: None,
            filter: String::new(),
            contract_filter: String::new(),
            json: "{ \"studio\": true, \"local\": [1, 2] }".into(),
            http: None,
        }
    }

    pub fn refresh(
        &mut self,
        app: &mut StudioApp,
        window: &mut prebind_webview::WebView,
    ) -> Result<()> {
        if matches!(self.active, 6..=8) {
            let (mut statuses, can_reconnect) = app.call(|modules| {
                let workspace = modules.resources_mut();
                let mut statuses = workspace.inspect();
                let can_reconnect = workspace.can_reconnect_studio();
                if let Ok(observation) = modules.observation("counter") {
                    statuses.push(ProviderStatus {
                        contract: observation.contract,
                        pid: observation.pid,
                        rss_kib: observation.pid.and_then(backend::rss),
                        metrics: observation.metrics,
                        direct: false,
                    });
                }
                Ok((statuses, can_reconnect))
            })?;
            statuses.push(backend::status(window.runtime()));
            self.views = statuses;
            self.can_reconnect = can_reconnect;
        }
        Ok(())
    }

    pub fn event(
        &mut self,
        action: &Action,
        app: &mut StudioApp,
        image: &Input,
        live: Option<&mut LiveSession>,
    ) -> Result<()> {
        let value = action.value.as_str();
        self.error = false;
        self.message = match (action.name.as_str(), self.active) {
            ("navigate", _) => {
                let next = TOOLS
                    .iter()
                    .position(|tool| tool.0 == value)
                    .ok_or_else(|| input("unknown tool"))?;
                if next == 1 {
                    self.history =
                        app.call(|modules| modules.resources_mut().history(String::new()))?;
                    self.filter.clear();
                    self.row = None;
                }
                self.active = next;
                "Tool ready"
            }
            ("image-apply", 0) => {
                let (profile, blur) = image_settings(value)?;
                let source = image.clone();
                self.preview = app.call(move |modules| {
                    modules.resources_mut().process_blur(&source, profile, blur)
                })?;
                self.profile = profile;
                self.blur = blur;
                "Preview processed and saved to history"
            }
            ("image-export", 0) if value.is_empty() => {
                let path = self.export.as_deref().ok_or_else(|| {
                    input("start with --export FILE.gz to authorize a destination")
                })?;
                pipeline::export(path, &self.preview.gzip)?;
                self.exported = true;
                "Gzip export written (create-new)"
            }
            ("db-filter", 1) => {
                let filter = search(value)?;
                let query = filter.clone();
                self.history = app.call(move |modules| modules.resources_mut().history(query))?;
                self.filter = filter;
                self.row = None;
                "History filtered"
            }
            ("db-detail", 1) => {
                let id = number(value)?;
                if !self.history.iter().any(|row| row.id == id) {
                    return Err(input("unknown history row"));
                }
                self.row = Some(id);
                "Run details loaded"
            }
            ("http-refresh", 2) if value.is_empty() => {
                let metadata = Metadata {
                    source: image.name.clone(),
                    profile: self.profile,
                };
                self.http = Some(app.call(move |modules| modules.resources_mut().http(&metadata))?);
                "Loopback response received"
            }
            ("json-pretty", 3) => {
                self.json = value.into();
                let parsed: prebind::Value = prebind::serde_json::from_str(value)?;
                let output = prebind::serde_json::to_string_pretty(&parsed)?;
                if output.len() > 8192 {
                    return Err(input("pretty JSON exceeds 8 KiB"));
                }
                self.json = output;
                "Valid JSON · formatted"
            }
            ("file-preview", 4) => {
                let index =
                    usize::try_from(number(value)?).map_err(|_| input("invalid file selection"))?;
                let files = self
                    .files
                    .as_ref()
                    .ok_or_else(|| input("start with --files DIR"))?;
                self.file = Some((index, files.preview(index)?));
                "File preview loaded"
            }
            ("provider-reconnect", 6) if matches!(value, "studio" | "catalog") => {
                let name = value.to_owned();
                app.call(move |modules| modules.resources_mut().reconnect(&name))?;
                "Pinned provider reconnected"
            }
            ("contract-filter", 7) => {
                self.contract_filter = search(value)?;
                "Contract filter updated"
            }
            ("refresh", 6..=8) if value.is_empty() => "Snapshot updated",
            ("live-reload", 9) if value.is_empty() => {
                live.ok_or_else(|| input("start in --live mode to reload"))?
                    .reload(app)?;
                "Pinned live module migrated"
            }
            _ => return Err(input("action is not available on this tool")),
        }
        .into();
        Ok(())
    }
}

fn search(value: &str) -> Result<String> {
    if value.len() > 128 || value.chars().any(char::is_control) {
        return Err(input("filter must be at most 128 bytes of plain text"));
    }
    Ok(value.trim().into())
}

fn number(value: &str) -> Result<u64> {
    if value.is_empty() || value.len() > 20 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(input("invalid numeric selection"));
    }
    value
        .parse()
        .map_err(|_| input("invalid numeric selection"))
}

fn image_settings(value: &str) -> Result<(Profile, f32)> {
    let mut fields = value.split(',');
    let get = || input("expected width, height and finite blur in range");
    let width = number(fields.next().ok_or_else(get)?)?;
    let height = number(fields.next().ok_or_else(get)?)?;
    let blur = fields
        .next()
        .ok_or_else(get)?
        .parse::<f32>()
        .map_err(|_| get())?;
    if fields.next().is_some()
        || !(16..=384).contains(&width)
        || !(16..=384).contains(&height)
        || !(0.0..=3.0).contains(&blur)
        || (blur * 4.0).fract() != 0.0
    {
        return Err(get());
    }
    Ok((
        Profile {
            width: width as u32,
            height: height as u32,
        },
        blur,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_parameters_reject_invalid_shape_and_bounds() {
        assert!(image_settings("128,96,1.25").is_ok());
        for value in [
            "128,96,NaN",
            "128,96,1,extra",
            "576,24,0",
            "128,96,-1",
            "128,96,1e-45",
            "path",
        ] {
            assert!(image_settings(value).is_err(), "{value}");
        }
        assert!(search(&"x".repeat(129)).is_err());
        assert!(number("../escape").is_err());
    }
}
