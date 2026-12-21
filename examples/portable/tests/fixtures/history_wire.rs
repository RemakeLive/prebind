pub const V1_HELLO: &str = include_str!("history-v1.json");

// Binary, seven-byte body: one call, method 0, tuple [""].
pub const V1_READ: &[u8] = &[7, 0, 0, 0x80, 0, 0, 0, 0, 0, 0x91, 0xa0];
// A call to the same name has method ID 1 in the v2 release.
pub const V2_READ: &[u8] = &[7, 0, 0, 0x80, 0, 1, 0, 0, 0, 0x91, 0xa0];
// Binary success containing MessagePack unsigned integer 42.
pub const SUCCESS_42: &[u8] = &[2, 0, 0, 0x80, 0, 42];
