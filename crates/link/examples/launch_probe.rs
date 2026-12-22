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
    show("plain inherited env", Launch::new(&cmd).args(args).spawn());
    show(
        "plain env_clear",
        Launch::new(&cmd).args(args).env_clear().spawn(),
    );
    show(
        "AC inherited env",
        Launch::new(&cmd).args(args).app_container(&profile).spawn(),
    );
    show(
        "AC env_clear",
        Launch::new(&cmd)
            .args(args)
            .env_clear()
            .app_container(&profile)
            .spawn(),
    );
    show(
        "AC env_clear + SystemRoot",
        Launch::new(&cmd)
            .args(args)
            .env_clear()
            .env("SystemRoot", &root)
            .app_container(&profile)
            .spawn(),
    );
    show(
        "AC inherited + current_dir",
        Launch::new(&cmd)
            .args(args)
            .current_dir(&dir)
            .app_container(&profile)
            .spawn(),
    );
    show(
        "AC inherited + pipes",
        Launch::new(&cmd)
            .args(args)
            .stdin(&r)
            .stdout(&w2)
            .app_container(&profile)
            .spawn(),
    );
    show(
        "AC inherited + job",
        Launch::new(&cmd)
            .args(args)
            .app_container(&profile)
            .spawn_in_job(&job),
    );
    let _ = (w, r2);
}

#[cfg(not(windows))]
fn main() {}
