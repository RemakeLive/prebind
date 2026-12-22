use super::*;

#[test]
fn opt_in_is_exact_and_default_does_not_open_the_gpu() {
    assert!(gpu_enabled(Some(OsStr::new("1"))));
    assert!(!gpu_enabled(None));
    for value in ["", "true", "01", "1 "] {
        assert!(!gpu_enabled(Some(OsStr::new(value))));
    }
    let mut provider = Provider::new(false);
    for error in [
        provider.gpu_adapter().unwrap_err(),
        provider.gpu_grayscale(vec![0; 4].into()).unwrap_err(),
        provider.gpu_invert(vec![0; 4].into()).unwrap_err(),
    ] {
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    }
    assert!(provider.gpu.is_none());
}

fn reject_bad_input(provider: &mut Provider) {
    for size in [0, 1, 3, 5, MAX_PIXELS * 4 + 4] {
        assert_eq!(
            provider
                .gpu_invert(vec![0; size].into())
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            provider
                .gpu_grayscale(vec![0; size].into())
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
}

#[test]
fn invalid_dimensions_fail_before_adapter_discovery() {
    let mut provider = Provider::new(true);
    reject_bad_input(&mut provider);
    assert!(provider.gpu.is_none());
}

#[test]
#[ignore = "requires PREBIND_COMPUTE_GPU=1 and a working local Vulkan or DX12 adapter"]
fn real_gpu_matches_exact_rgba_reference() -> Result<()> {
    let enabled = std::env::var_os("PREBIND_COMPUTE_GPU");
    assert!(
        gpu_enabled(enabled.as_deref()),
        "set PREBIND_COMPUTE_GPU=1 to run the GPU test"
    );
    let mut provider = Provider::new(true);
    reject_bad_input(&mut provider);
    let adapter = provider.gpu_adapter()?;
    println!("Compute adapter: {adapter}");
    for pixels in [1, 65, MAX_PIXELS, 65] {
        let rgba: Vec<u8> = (0..pixels)
            .flat_map(|i| {
                [
                    i.wrapping_mul(59) as u8,
                    (i ^ (i >> 4)) as u8,
                    i.wrapping_mul(13).wrapping_add(177) as u8,
                    i.wrapping_add(37) as u8,
                ]
            })
            .collect();
        let (packed, remainder) = rgba.as_chunks::<4>();
        assert!(remainder.is_empty());
        let grayscale: Vec<u8> = packed
            .iter()
            .flat_map(|&[r, g, b, a]| {
                let gray =
                    ((77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b) + 128) >> 8) as u8;
                [gray, gray, gray, a]
            })
            .collect();
        let invert: Vec<u8> = packed
            .iter()
            .flat_map(|&[r, g, b, a]| [!r, !g, !b, a])
            .collect();
        assert_eq!(provider.gpu_grayscale(rgba.clone().into())?.0, grayscale);
        assert_eq!(provider.gpu_invert(rgba.into())?.0, invert);
    }
    assert_eq!(provider.gpu_adapter()?, adapter);
    Ok(())
}
