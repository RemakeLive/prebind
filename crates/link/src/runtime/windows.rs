use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::mpsc;
use std::time::Duration;

use win_custody::{
    anonymous_pipe, current_user_sid_string, AppContainerAccess, AppContainerProfile, Job,
    JobLimits, Launch, Process, SecurityDescriptor, WaitOutcome,
};

use crate::digest;

const REAP_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) struct Isolation {
    job: Option<Job>,
    process: Option<Process>,
    stage: Option<Stage>,
}

impl Isolation {
    pub(super) fn pid(&self) -> Option<u32> {
        let process = self.process.as_ref()?;
        if process.exit_code().ok()?.is_some() {
            return None;
        }
        process.pid().ok()
    }
}

impl Drop for Isolation {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            let _ = job.terminate(1);
        }
        let process = self.process.take().expect("isolated provider process");
        let stage = self.stage.take().expect("isolated provider stage");
        if matches!(process.wait(Some(REAP_TIMEOUT)), Ok(WaitOutcome::Signaled)) {
            drop(stage);
        } else {
            defer_cleanup(process, stage);
        }
    }
}

struct Stage {
    directory: tempfile::TempDir,
    profile: Profile,
}

struct Profile(Option<AppContainerProfile>);

impl Profile {
    fn create() -> io::Result<Self> {
        let mut random = [0; 16];
        getrandom::fill(&mut random)
            .map_err(|_| io::Error::other("could not generate an AppContainer profile name"))?;
        let name = format!("Link.Provider.{:032x}", u128::from_le_bytes(random));
        let profile =
            AppContainerProfile::create_or_open(&name, "Link Provider", "Isolated Link provider")
                .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("could not create an AppContainer profile: {error}"),
                )
            })?;
        if !profile.was_created() {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "AppContainer profile already exists",
            ));
        }
        Ok(Self(Some(profile)))
    }

    fn get(&self) -> &AppContainerProfile {
        self.0.as_ref().expect("owned AppContainer profile")
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        if let Some(profile) = self.0.take() {
            let _ = profile.delete();
        }
    }
}

pub(super) fn launch(path: &Path, pin: &str) -> io::Result<(Isolation, File, File)> {
    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Windows isolation requires a standalone .exe",
        ));
    }
    let profile = Profile::create()?;
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::NotFound,
                "no private Windows LocalAppData directory",
            )
        })?
        .canonicalize()?;
    if !matches!(root.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Windows isolation requires local staging",
        ));
    }
    let plain = root
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|text| text.as_bytes().get(1) == Some(&b':'))
        .map_or(root.clone(), PathBuf::from);
    let directory = tempfile::Builder::new()
        .prefix("link-provider-")
        .tempdir_in(plain)?;
    let stage = Stage { directory, profile };
    let staged = stage.directory.path().join("provider.exe");
    {
        let mut source = File::open(path)?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)?;
        io::copy(&mut source, &mut output)?;
    }
    if !digest(&staged)?.eq_ignore_ascii_case(pin) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "staged executable pin mismatch",
        ));
    }

    let user = current_user_sid_string()?;
    SecurityDescriptor::from_sddl(&format!("D:P(A;OICI;GA;;;SY)(A;OICI;GA;;;{user})"))?
        .apply_to_tree(stage.directory.path(), true)?;
    let profile = stage.profile.get();
    profile.grant_path(stage.directory.path(), AppContainerAccess::ReadExecute)?;
    profile.grant_path(&staged, AppContainerAccess::ReadExecute)?;

    let job = Job::create(
        &JobLimits::new()
            .kill_on_close(true)
            .active_processes(1)
            .process_memory(512 * 1024 * 1024),
    )?;
    let (child_input, input) = anonymous_pipe()?;
    let (output, child_output) = anonymous_pipe()?;
    let mut launch = Launch::new(staged);
    launch.env_clear();
    for name in ["SystemRoot", "windir", "SystemDrive"] {
        if let Some(value) = std::env::var_os(name) {
            launch.env(name, value);
        }
    }
    if let Some(root) = std::env::var_os("SystemRoot") {
        launch.env("PATH", Path::new(&root).join("System32"));
    }
    launch.env("TEMP", stage.directory.path());
    launch.env("TMP", stage.directory.path());
    let process = launch
        .current_dir(stage.directory.path())
        .app_container(profile)
        .stdin(&child_input)
        .stdout(&child_output)
        .spawn_in_job(&job)
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("could not start the AppContainer provider in its job: {error}"),
            )
        })?;
    Ok((
        Isolation {
            job: Some(job),
            process: Some(process),
            stage: Some(stage),
        },
        File::from(output),
        File::from(input),
    ))
}

fn defer_cleanup(process: Process, stage: Stage) {
    let (send, receive) = mpsc::channel::<(Process, Stage)>();
    let worker = std::thread::Builder::new()
        .name("link-isolation-reap".into())
        .spawn(move || {
            if let Ok((process, stage)) = receive.recv() {
                if !matches!(process.wait(None), Ok(WaitOutcome::Signaled)) {
                    std::mem::forget(stage);
                }
            }
        });
    if worker.is_err() {
        std::mem::forget(stage);
    } else if let Err(mpsc::SendError((_, stage))) = send.send((process, stage)) {
        std::mem::forget(stage);
    }
}
