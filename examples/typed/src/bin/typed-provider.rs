#![forbid(unsafe_code)]

fn main() -> prebind::Result<()> {
    prebind::serve(prebind_typed_example::SampleService(
        prebind_typed_example::Example,
    ))
}
