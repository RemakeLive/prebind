#![forbid(unsafe_code)]

fn main() -> prebind::Result<()> {
    prebind::serve(prebind_typed_example::ProbeService(
        prebind_typed_example::Identity,
    ))
}
