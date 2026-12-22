#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::PathBuf;

fn main() -> io::Result<()> {
    let recipe_path = if cfg!(feature = "composed") {
        "../../../recipes/workbench.toml"
    } else {
        "../../../recipes/studio.toml"
    };
    println!("cargo:rerun-if-changed={recipe_path}");
    let recipe = prebind_codegen::recipe(&fs::read_to_string(recipe_path)?)?;
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    fs::write(out.join("studio.rs"), recipe.artifact.generate()?)?;
    fs::write(out.join("adapter.rs"), recipe.provider)
}
