@group(0) @binding(0) var<storage, read_write> pixels: array<u32>;

@compute @workgroup_size(64)
fn grayscale(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= arrayLength(&pixels) {
        return;
    }
    let pixel = pixels[id.x];
    let r = pixel & 255u;
    let g = (pixel >> 8u) & 255u;
    let b = (pixel >> 16u) & 255u;
    let gray = (77u * r + 150u * g + 29u * b + 128u) >> 8u;
    pixels[id.x] = (pixel & 0xff000000u) | (gray * 0x00010101u);
}

@compute @workgroup_size(64)
fn invert(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= arrayLength(&pixels) {
        return;
    }
    pixels[id.x] ^= 0x00ffffffu;
}
