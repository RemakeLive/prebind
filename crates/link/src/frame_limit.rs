/// Maximum frame size including the four-byte length prefix.
pub const MAX_FRAME: usize = 1024 * 1024;
pub(crate) const MAX_BODY: usize = MAX_FRAME - 4;
