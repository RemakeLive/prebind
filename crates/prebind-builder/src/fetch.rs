use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use toml_edit::{DocumentMut, Item, TableLike};

use crate::{
    cache::{self, Cache, Key},
    install::{self, Named, Project},
    invalid,
};

const DEADLINE: Duration = Duration::from_secs(60);

pub(crate) struct Selection {
    pub key: Key,
    provider: String,
    pub prepared: bool,
    release: Option<Release>,
}

struct Release {
    github: Github,
    contract_asset: String,
    provider_asset: String,
}

pub(crate) struct Github {
    repo: String,
    tag: String,
}

pub(crate) fn selection(root: &Path, name: &str, host: &str) -> io::Result<Selection> {
    candidate(root, name, host)?
        .ok_or_else(|| invalid(format!("no Prebind.toml target {host} for {name}")))
}

pub(crate) fn candidate(root: &Path, name: &str, host: &str) -> io::Result<Option<Selection>> {
    install::module_name(name)?;
    candidate_from(&read_catalog(root)?, name, host)
}

pub(crate) fn read_catalog(root: &Path) -> io::Result<DocumentMut> {
    let bytes = cache::read_bounded(&root.join("Prebind.toml"), prebind_codegen::MAX_INPUT)?;
    let text = std::str::from_utf8(&bytes).map_err(|error| invalid(error.to_string()))?;
    text.parse()
        .map_err(|error: toml_edit::TomlError| invalid(error.to_string()))
}

pub(crate) fn selection_from(spec: &DocumentMut, name: &str, host: &str) -> io::Result<Selection> {
    install::module_name(name)?;
    candidate_from(spec, name, host)?
        .ok_or_else(|| invalid(format!("no Prebind.toml target {host} for {name}")))
}

pub(crate) fn candidate_from(
    spec: &DocumentMut,
    name: &str,
    host: &str,
) -> io::Result<Option<Selection>> {
    let providers = spec
        .get("providers")
        .and_then(Item::as_table_like)
        .ok_or_else(|| invalid("expected a providers table in Prebind.toml"))?;
    if spec
        .iter()
        .any(|(key, _)| !matches!(key, "providers" | "aliases"))
        || providers.len() > prebind::distribution::MAX_INSTALLS
    {
        return Err(invalid("invalid Prebind.toml provider catalog"));
    }
    let name = crate::prepare::catalog_alias(spec, name)?.map_or(name, |(provider, _)| provider);
    let Some(entry) = providers.get(name) else {
        return Ok(None);
    };
    let targets = entry
        .as_table_like()
        .filter(|entry| entry.len() == 1)
        .and_then(|entry| entry.get("targets"))
        .and_then(Item::as_table_like)
        .ok_or_else(|| invalid(format!("no explicit Prebind.toml targets for {name}")))?;
    let Some(target) = targets.get(host) else {
        return Ok(None);
    };
    let target = target
        .as_table_like()
        .ok_or_else(|| invalid("expected Prebind.toml target table"))?;
    let key = Key::new(
        field(target, "contract_sha256")?,
        field(target, "provider_sha256")?,
    )?;
    let prepared = target.get("prepared").is_some();
    let release = match target.len() {
        2 if !prepared => None,
        3 if prepared
            && target.get("prepared").and_then(Item::as_str) == Some(name)
            && crate::prepare::prepared(name).is_some_and(|(provider, _)| provider == name) =>
        {
            None
        }
        6 if !prepared => {
            let repo = field(target, "repo")?;
            let tag = field(target, "tag")?;
            let github = Github::new(repo, tag)?;
            let contract_asset = field(target, "contract_asset")?;
            let provider_asset = field(target, "provider_asset")?;
            if ![contract_asset, provider_asset]
                .into_iter()
                .all(label_is_exact)
            {
                return Err(invalid("expected an exact, simple GitHub release name"));
            }
            if contract_asset == provider_asset {
                return Err(invalid(
                    "contract and provider release assets must be distinct",
                ));
            }
            Some(Release {
                github,
                contract_asset: contract_asset.into(),
                provider_asset: provider_asset.into(),
            })
        }
        _ => {
            return Err(invalid(
                "expected only pins or pins and all four release fields",
            ))
        }
    };
    Ok(Some(Selection {
        key,
        provider: name.into(),
        prepared,
        release,
    }))
}

impl Selection {
    pub(crate) fn is_release(&self) -> bool {
        self.release.is_some()
    }
}

fn field<'a>(target: &'a dyn TableLike, key: &str) -> io::Result<&'a str> {
    target
        .get(key)
        .and_then(Item::as_str)
        .ok_or_else(|| invalid(format!("expected {key} in Prebind.toml target")))
}

fn label_is_exact(value: &str) -> bool {
    value.len() <= 128
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub(crate) fn run(name: &OsStr, manifest: &Path) -> io::Result<()> {
    let name = cache::word(name)?;
    let host = install::current_host()?;
    let project = Project::open(manifest)?;
    let Selection {
        key,
        provider: canonical,
        release,
        ..
    } = selection(&project.root, name, &host)?;
    let release = release.ok_or_else(|| {
        invalid("fetch requires explicit GitHub release settings in Prebind.toml")
    })?;
    let download = cache::private_temp(&project.root, ".prebind-fetch-")?;
    let contract = download.path().join("contract.json");
    let provider = download.path().join("provider");
    drop(project);
    release.github.download(
        &release.contract_asset,
        &contract,
        prebind_codegen::MAX_INPUT as u64,
    )?;
    release
        .github
        .download(&release.provider_asset, &provider, cache::MAX_EXE)?;
    let named = Named::read(&contract, Some(&key.contract))?;
    if named.artifact.name != canonical {
        return Err(invalid(
            "downloaded contract does not name the selected provider",
        ));
    }
    cache::verify_executable(&provider, &key.provider)?;
    release.github.attest(&contract)?;
    release.github.attest(&provider)?;
    // Reopen the inputs after invoking the external verifier.
    let named = Named::read(&contract, Some(&key.contract))?;
    let key = Cache::open(&host)?.put(&named, &provider, &key.provider)?;
    cache::print_key(&key, &host);
    Ok(())
}

impl Github {
    pub(crate) fn new(repo: &str, tag: &str) -> io::Result<Self> {
        let (owner, repository) = repo
            .split_once('/')
            .ok_or_else(|| invalid("expected repo OWNER/REPOSITORY"))?;
        if ![owner, repository, tag].into_iter().all(label_is_exact) {
            return Err(invalid("expected an exact, simple GitHub release name"));
        }
        Ok(Self {
            repo: repo.into(),
            tag: tag.into(),
        })
    }

    pub(crate) fn download(&self, asset: &str, path: &Path, cap: u64) -> io::Result<()> {
        if !label_is_exact(asset) {
            return Err(invalid("expected an exact, simple GitHub release name"));
        }
        let mut file = File::create_new(path)?;
        let mut child = gh()
            .args([
                "release",
                "download",
                &self.tag,
                "--repo",
                &self.repo,
                "--pattern",
                asset,
                "--output",
                "-",
            ])
            .stdout(Stdio::piped())
            .spawn()?;
        let mut pipe = child.stdout.take().expect("piped stdout").take(cap + 1);
        thread::scope(|scope| {
            let read = scope.spawn(move || -> io::Result<()> {
                if io::copy(&mut pipe, &mut file)? > cap {
                    return Err(invalid("release asset exceeds size limit"));
                }
                file.flush()
            });
            let start = Instant::now();
            while !read.is_finished() {
                if start.elapsed() >= DEADLINE {
                    stop(&mut child);
                    return Err(timed_out());
                }
                thread::sleep(Duration::from_millis(20));
            }
            let result = read
                .join()
                .map_err(|_| io::Error::other("release reader panicked"))
                .and_then(|result| result);
            if result.is_err() {
                stop(&mut child);
                return result;
            }
            wait(&mut child, start, "GitHub release download failed")
        })
    }

    pub(crate) fn attest(&self, path: &Path) -> io::Result<()> {
        let mut child = gh()
            .args(["attestation", "verify"])
            .arg(path)
            .args(["--repo", &self.repo])
            .spawn()?;
        wait(
            &mut child,
            Instant::now(),
            "GitHub release attestation verification failed",
        )
    }
}

fn gh() -> Command {
    let mut command = Command::new("gh");
    command
        .env("GH_HOST", "github.com")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn timed_out() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "GitHub release command exceeded 60 seconds",
    )
}

fn wait(child: &mut Child, start: Instant, failure: &str) -> io::Result<()> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(invalid(failure)),
            Ok(None) if start.elapsed() < DEADLINE => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                stop(child);
                return Err(timed_out());
            }
            Err(error) => {
                stop(child);
                return Err(error);
            }
        }
    }
}
