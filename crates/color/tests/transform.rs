use color::{AlphaFormat, Error, HdrTransfer, PixelFormat, PixelLayout, Profile, Transform};

const RGBA: PixelLayout = PixelLayout {
    format: PixelFormat::Rgba8,
    alpha: AlphaFormat::Unpremultiplied,
};

#[test]
fn leaves_the_destination_untouched_when_the_pixel_counts_differ() {
    let profile = Profile::SRGB;
    let transform = Transform::new(RGBA, &profile, RGBA, &profile).expect("sRGB format conversion");
    let mut output = [253; 4];
    assert_eq!(transform.convert(&[0; 8], &mut output), Err(Error::InvalidBuffer));
    assert_eq!(output, [253; 4], "the output should survive a length error");
    assert_eq!(transform.convert_in_place(&mut output[..3]), Err(Error::InvalidBuffer));
    assert_eq!(output, [253; 4], "partial pixels must not change the buffer");
}

#[test]
fn constructed_hdr_profile_converts_finite_pixels_to_extended_range() {
    let xyz = Profile::XYZ_D50;
    let matrix = xyz.to_xyz_d50().expect("the XYZ connection matrix");
    let pq = Profile::from_rgb_hdr(matrix, HdrTransfer::Pq).expect("valid CICP matrix");
    let float = PixelLayout { format: PixelFormat::RgbaF32Le, alpha: RGBA.alpha };
    let transform = Transform::new(RGBA, &pq, float, &xyz).expect("PQ to linear XYZ");
    let mut output = [0; 16];
    transform.convert(&[255, 255, 255, 128], &mut output).expect("one complete pixel");
    let [r, g, b, a] = std::array::from_fn(|i| f32::from_le_bytes(output.as_chunks::<4>().0[i]));
    assert!((49. ..50.).contains(&r), "full PQ white must exceed the SDR range, found {r}");
    assert_eq!([r, r, 128. * (1. / 255.)], [g, b, a]);
}
