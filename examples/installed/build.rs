#![forbid(unsafe_code)]

fn main() {
    let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    link::installed_bindings(project).expect("run cargo link install for this project");
}
