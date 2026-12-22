#![forbid(unsafe_code)]

fn main() {
    let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    prebind::installed_bindings(project).expect("run cargo prebind install for this project");
}
