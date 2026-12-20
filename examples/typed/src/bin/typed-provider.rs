#![forbid(unsafe_code)]

fn main() -> link::Result<()> {
    link::serve(link_typed_example::SampleService(
        link_typed_example::Example,
    ))
}
