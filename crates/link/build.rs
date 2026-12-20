#![forbid(unsafe_code)]

fn main() {
    let target = std::env::var("TARGET").expect("Cargo target triple");
    println!("cargo:rustc-env=LINK_SDK_TARGET={target}");
}
