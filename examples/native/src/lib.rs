#![deny(unsafe_op_in_unsafe_fn)]

prebind_native::export!(prebind_typed_example::ProbeService(
    prebind_typed_example::Identity
));
