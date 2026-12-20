#![deny(unsafe_code)]

#[allow(unsafe_code)]
mod bindings {
    use super::Probe;

    wit_bindgen::generate!({ path: "../wit", world: "probe" });

    export!(Probe);
}

struct Probe;

impl bindings::Guest for Probe {
    fn noop() {}

    fn increment(n: u64) -> Result<u64, String> {
        #[cfg(feature = "trap-fixture")]
        match n {
            n if n == u64::MAX - 1 => loop {
                std::hint::black_box(n);
            },
            n if n == u64::MAX - 2 => panic!("fixture trap"),
            n if n == u64::MAX - 3 => {
                let _ = core::arch::wasm32::memory_grow::<0>(512);
            }
            _ => {}
        }
        n.checked_add(1).ok_or_else(|| "overflow".into())
    }

    fn echo(bytes: Vec<u8>) -> Vec<u8> {
        bytes
    }
}
