#![forbid(unsafe_code)]

#[cfg(feature = "distribution")]
fn main() {
    let target = std::env::var("TARGET").expect("Cargo target triple");
    println!("cargo:rustc-env=PREBIND_SDK_TARGET={target}");
}

#[cfg(not(feature = "distribution"))]
fn main() {}
