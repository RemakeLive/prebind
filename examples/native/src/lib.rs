#![deny(unsafe_op_in_unsafe_fn)]

link_native::export!(link_typed_example::ProbeService(
    link_typed_example::Identity
));
