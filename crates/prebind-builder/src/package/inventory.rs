use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use prebind::distribution::{self, Lock};
use prebind::serde_json::{self, json, Value};

use crate::{build, cache, install::Project, invalid};

use super::{
    bundle::{self, Role, Stage},
    native,
};

const MAX_METADATA: usize = 16 * 1024 * 1024;
const MAX_INPUT: usize = 4 * 1024 * 1024;
const MAX_PACKAGES: usize = 1024;
const MAX_EDGES: usize = 16384;

pub(super) struct Metadata {
    pub value: Value,
    root: String,
    inputs: [(PathBuf, String); 2],
}

impl Metadata {
    pub fn read(project: &Project, target: &str) -> io::Result<Self> {
        let manifest_pin = file_hash(&project.manifest)?;
        let mut child = build::tool("cargo", "CARGO")
            .current_dir(&project.root)
            .args([
                "metadata",
                "--format-version=1",
                "--offline",
                "--locked",
                "--filter-platform",
                target,
                "--manifest-path",
            ])
            .arg(&project.manifest)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut bytes = Vec::new();
        let read = child
            .stdout
            .take()
            .expect("metadata stdout")
            .take(MAX_METADATA as u64 + 1)
            .read_to_end(&mut bytes);
        if read.is_err() || bytes.len() > MAX_METADATA {
            let _ = child.kill();
            let _ = child.wait();
            read?;
            return Err(invalid("Cargo package metadata exceeds size limit"));
        }
        if !child.wait()?.success() {
            return Err(invalid("offline locked Cargo metadata failed"));
        }
        let value: Value = serde_json::from_slice(&bytes)?;
        let root = array(&value["packages"])?
            .iter()
            .find(|pkg| {
                pkg["manifest_path"]
                    .as_str()
                    .map(Path::new)
                    .is_some_and(|path| {
                        path == project.manifest
                            || path
                                .canonicalize()
                                .is_ok_and(|path| path == project.manifest)
                    })
            })
            .ok_or_else(|| invalid("expected a package manifest, not a virtual workspace"))?;
        let root = text(&root["id"])?.to_owned();
        let cargo_lock = Path::new(text(&value["workspace_root"])?).join("Cargo.lock");
        let lock_pin = file_hash(&cargo_lock)?;
        let metadata = Self {
            value,
            root,
            inputs: [
                (project.manifest.clone(), manifest_pin),
                (cargo_lock, lock_pin),
            ],
        };
        metadata.verify_inputs()?;
        Ok(metadata)
    }

    pub fn verify_inputs(&self) -> io::Result<()> {
        for (path, hash) in &self.inputs {
            if file_hash(path)? != *hash {
                return Err(invalid(
                    "Cargo manifest or workspace lock changed during packaging",
                ));
            }
        }
        Ok(())
    }

    pub fn resources(&self) -> io::Result<Vec<String>> {
        let pkg = array(&self.value["packages"])?
            .iter()
            .find(|pkg| pkg["id"] == self.root)
            .expect("validated metadata root");
        let Some(settings) = pkg["metadata"].get("prebind_package") else {
            return Ok(Vec::new());
        };
        let settings = settings
            .as_object()
            .filter(|table| table.len() == 1)
            .ok_or_else(|| invalid("prebind_package metadata must contain only resources"))?;
        let values = array(
            settings
                .get("resources")
                .ok_or_else(|| invalid("missing prebind_package.resources"))?,
        )?;
        if values.len() > 64 {
            return Err(invalid("too many explicit package resources"));
        }
        let mut resources = BTreeSet::new();
        for resource in values {
            let path = text(resource)?;
            bundle::path(path)?;
            bundle::validate_role(path, Role::Resource)?;
            if !resources.insert(path.to_owned()) {
                return Err(invalid("duplicate package resource path"));
            }
        }
        Ok(resources.into_iter().collect())
    }

    pub fn documents(
        &self,
        bin: &str,
        stage: &Stage<'_>,
        artifacts: &[Value],
    ) -> io::Result<(Value, Value)> {
        let packages = keyed(array(&self.value["packages"])?)?;
        let nodes = keyed(array(&self.value["resolve"]["nodes"])?)?;
        let graph = reachable(&self.root, &nodes)?;
        let root = packages
            .get(self.root.as_str())
            .ok_or_else(|| invalid("missing root Cargo package"))?;
        let mut sorted = graph.keys().copied().collect::<Vec<_>>();
        sorted.sort_by_key(|id| {
            let pkg = packages.get(id);
            (
                pkg.and_then(|p| p["name"].as_str()),
                pkg.and_then(|p| p["version"].as_str()),
                *id,
            )
        });
        let refs = sorted
            .iter()
            .enumerate()
            .map(|(index, &id)| (id, format!("cargo-{}", index + 1)))
            .collect::<BTreeMap<_, _>>();
        let root_id = &refs[self.root.as_str()];
        let app = stage
            .index
            .files
            .iter()
            .find(|entry| entry.role == Role::Application)
            .expect("staged app");
        let root_license = license(root)?;
        let mut application = json!({
            "type": "application", "bom-ref": root_id, "name": text(&root["name"])?,
            "version": text(&root["version"])?, "hashes": [{"alg": "SHA-256", "content": app.sha256}],
            "properties": [{"name": "prebind:bin", "value": bin}, {"name": "prebind:target", "value": stage.index.target}],
        });
        if let Some(expression) = root_license {
            application["licenses"] = json!([{ "expression": expression }]);
        }
        let mut cargo = Vec::new();
        let mut components = Vec::new();
        let mut dependencies = Vec::new();
        for id in sorted {
            let item = packages
                .get(id)
                .ok_or_else(|| invalid("unresolved Cargo package"))?;
            let source = match item["source"].as_str() {
                None => "local",
                Some(source)
                    if source.starts_with("registry+") || source.starts_with("sparse+") =>
                {
                    "registry"
                }
                Some(source) if source.starts_with("git+") => "git",
                _ => "other",
            };
            let name = text(&item["name"])?;
            let version = text(&item["version"])?;
            let license = license(item)?;
            let id_ref = &refs[id];
            let dependencies_ref = graph[id]
                .iter()
                .map(|dep| refs[dep].as_str())
                .collect::<BTreeSet<_>>();
            cargo.push(json!({
                "ref": id_ref, "name": name, "version": version, "source_kind": source,
                "license": license, "license_file_declared": item["license_file"].is_string(),
                "depends_on": dependencies_ref,
            }));
            dependencies.push(json!({"ref": id_ref, "dependsOn": dependencies_ref}));
            if id != self.root {
                let mut component = json!({
                    "type": "library", "bom-ref": id_ref, "name": name, "version": version,
                    "properties": [{"name": "prebind:cargo-source-kind", "value": source}],
                });
                if let Some(license) = license {
                    component["licenses"] = json!([{ "expression": license }]);
                }
                components.push(component);
            }
        }
        let mut providers = Vec::new();
        for artifact in artifacts
            .iter()
            .filter(|artifact| artifact["role"] == "provider")
        {
            let name = text(&artifact["name"])?;
            let id_ref = format!("prebind-provider-{name}");
            let mut properties =
                vec![json!({"name": "prebind:dependency-graph", "value": "opaque"})];
            if let Some(pin) = artifact["contract_sha256"].as_str() {
                properties.push(json!({"name": "prebind:contract-sha256", "value": pin}));
            }
            components.push(json!({
                "type": "application", "bom-ref": id_ref, "name": name,
                "version": text(&artifact["wire_version"])?, "properties": properties,
                "hashes": [{"alg": "SHA-256", "content": artifact["sha256"]}],
            }));
            providers.push(id_ref);
        }
        if !providers.is_empty() {
            let root_dependencies = dependencies
                .iter_mut()
                .find(|row| row["ref"] == *root_id)
                .expect("root dependency row");
            let dependencies = root_dependencies["dependsOn"]
                .as_array_mut()
                .expect("dependency list");
            dependencies.extend(providers.into_iter().map(Value::String));
            dependencies.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
        let inventory = json!({
            "format": 1, "target": stage.index.target, "generation": stage.index.generation,
            "cargo_root": root_id, "cargo_packages": cargo, "executables": artifacts,
            "cargo_lock_sha256": self.inputs[1].1,
        });
        let sbom = json!({
            "bomFormat": "CycloneDX", "specVersion": "1.5", "version": 1,
            "metadata": { "component": application }, "components": components, "dependencies": dependencies,
        });
        Ok((inventory, sbom))
    }
}

pub(super) fn artifacts(stage: &Stage<'_>, lock: Option<&Lock>) -> io::Result<Vec<Value>> {
    let mut rows = Vec::new();
    for file in stage
        .index
        .files
        .iter()
        .filter(|entry| entry.role.executable())
    {
        let libs = native::imports(
            &stage.root.join(bundle::path(&file.path)?),
            &stage.index.target,
        )?;
        let mut entry = json!({
            "path": file.path, "sha256": file.sha256, "native_imports": libs,
            "role": if file.role == Role::Application { "application" } else { "provider" }
        });
        if file.role == Role::Provider {
            let locked = lock
                .and_then(|lock| {
                    lock.index.entries.iter().find(|entry| {
                        Some(entry.path.as_str()) == file.path.strip_prefix(".prebind/")
                    })
                })
                .ok_or_else(|| invalid("provider is not in the Prebind lock"))?;
            entry["name"] = json!(locked.name);
            entry["wire_version"] = json!(locked.version.to_string());
            entry["schema_sha256"] = json!(locked.schema_sha256);
            entry["contract_sha256"] = json!(locked.contract_sha256);
            entry["dependency_graph"] = json!("opaque");
        }
        rows.push(entry);
    }
    rows.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(rows)
}

fn file_hash(path: &Path) -> io::Result<String> {
    Ok(distribution::hash(&cache::read_bounded(path, MAX_INPUT)?))
}

fn text(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .filter(|text| text.len() <= 4096)
        .ok_or_else(|| invalid("missing or oversized Cargo metadata field"))
}

fn array(value: &Value) -> io::Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid("missing Cargo metadata array"))
}

fn keyed(values: &[Value]) -> io::Result<BTreeMap<&str, &Value>> {
    if values.len() > MAX_PACKAGES {
        return Err(invalid("Cargo graph package count exceeds limit"));
    }
    let mut map = BTreeMap::new();
    for value in values {
        if map.insert(text(&value["id"])?, value).is_some() {
            return Err(invalid("duplicate Cargo graph package ID"));
        }
    }
    Ok(map)
}

fn license(item: &Value) -> io::Result<Option<&str>> {
    if item["license"].is_null() {
        return Ok(None);
    }
    let license = text(&item["license"])?;
    if license.chars().any(char::is_control) || license.contains(['\\', ':']) {
        return Err(invalid("invalid Cargo license declaration"));
    }
    Ok(Some(license))
}

fn reachable<'a>(
    root: &'a str,
    nodes: &BTreeMap<&'a str, &'a Value>,
) -> io::Result<BTreeMap<&'a str, BTreeSet<&'a str>>> {
    let mut queued = BTreeSet::from([root]);
    let mut queue = VecDeque::from([root]);
    let mut graph = BTreeMap::new();
    let mut edges = 0;
    while let Some(id) = queue.pop_front() {
        let node = nodes
            .get(id)
            .ok_or_else(|| invalid("missing Cargo resolve node"))?;
        let mut deps = BTreeSet::new();
        for dep in array(&node["deps"])? {
            if !array(&dep["dep_kinds"])?
                .iter()
                .any(|kind| kind["kind"].is_null() || kind["kind"] == "build")
            {
                continue;
            }
            let pkg = text(&dep["pkg"])?;
            deps.insert(pkg);
            if queued.insert(pkg) {
                queue.push_back(pkg);
            }
        }
        edges += deps.len();
        if edges > MAX_EDGES {
            return Err(invalid("Cargo graph dependency count exceeds limit"));
        }
        graph.insert(id, deps);
    }
    Ok(graph)
}
