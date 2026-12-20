fn main() {
    println!(
        "cargo:rustc-env=LINK_CARGO_TARGET={}",
        std::env::var("TARGET").expect("Cargo TARGET")
    );
}
