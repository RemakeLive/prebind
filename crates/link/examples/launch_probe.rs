#[cfg(windows)]
fn main() {
    use win_custody::{anonymous_pipe, AppContainerProfile, Job, JobLimits, Launch};
    let root = std::env::var_os("SystemRoot").unwrap();
    let cmd = std::path::Path::new(&root).join("System32").join("cmd.exe");
    let name = format!("link-probe-{}", std::process::id());
    let profile = AppContainerProfile::create_or_open(&name, "probe", "probe").unwrap();
    let dir = std::env::temp_dir();
    let (r, w) = anonymous_pipe().unwrap();
    let (r2, w2) = anonymous_pipe().unwrap();
    let job = Job::create(&JobLimits::new().kill_on_close(true).active_processes(1)).unwrap();
    let show = |label: &str, result: std::io::Result<win_custody::Process>| match result {
        Ok(p) => {
            let _ = p.wait(Some(std::time::Duration::from_secs(10)));
            println!("{label}: ok");
        }
        Err(e) => println!("{label}: ERR {e}"),
    };
    let args = ["/d", "/c", "exit 0"];
    let names = [
        "SystemRoot",
        "windir",
        "SystemDrive",
        "ALLUSERSPROFILE",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "ProgramData",
        "USERNAME",
        "USERDOMAIN",
        "COMPUTERNAME",
        "ProgramFiles",
        "TEMP",
        "TMP",
        "PATH",
        "PATHEXT",
        "HOMEDRIVE",
        "HOMEPATH",
        "COMSPEC",
        "OS",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
    ];
    for name in names {
        let mut launch = Launch::new(&cmd);
        launch.args(args).env_clear().app_container(&profile);
        if let Some(v) = std::env::var_os(name) {
            launch.env(name, v);
        }
        show(&format!("AC clear + {name}"), launch.spawn());
    }
    let mut all = Launch::new(&cmd);
    all.args(args).env_clear().app_container(&profile);
    for name in names {
        if let Some(v) = std::env::var_os(name) {
            all.env(name, v);
        }
    }
    show("AC clear + all names", all.spawn());
    show(
        "AC clear + one dummy",
        Launch::new(&cmd)
            .args(args)
            .env_clear()
            .env("X", "1")
            .app_container(&profile)
            .spawn(),
    );
    let _ = (&job, &r, &w2);
    let _ = (w, r2);
}

#[cfg(not(windows))]
fn main() {}
