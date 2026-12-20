#![forbid(unsafe_code)]

fn main() -> link::Result<()> {
    link::serve(link_typed_example::ProbeService(
        link_typed_example::Identity,
    ))
}
