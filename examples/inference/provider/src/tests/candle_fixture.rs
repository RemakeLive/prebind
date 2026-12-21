pub fn dense_relu() -> Vec<u8> {
    file(
        r#"{"weight":{"dtype":"F32","shape":[3,2],"data_offsets":[0,24]},"bias":{"dtype":"F32","shape":[3],"data_offsets":[24,36]}}"#,
        &[1.0, -2.0, 3.0, 4.0, -1.0, 0.0, 0.0, 1.0, -2.0],
    )
}

pub fn file(header: &str, values: &[f32]) -> Vec<u8> {
    let pad = (8 - header.len() % 8) % 8;
    let mut bytes = ((header.len() + pad) as u64).to_le_bytes().to_vec();
    bytes.extend_from_slice(header.as_bytes());
    bytes.resize(bytes.len() + pad, b' ');
    bytes.extend(values.iter().flat_map(|value| value.to_le_bytes()));
    bytes
}
