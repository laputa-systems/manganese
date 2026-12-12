use bmp_ico::{Decoder, FeedError, Format, Limits, Reception, Size};

const LIMITS: Limits = Limits { input_bytes: 256, frame_pixels: 16, frames: 4 };

fn bitmap() -> Vec<u8> {
    let mut bytes = b"BM".to_vec();
    for value in [126u32, 0, 122, 108, 1, 1] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(32u16.to_le_bytes());
    bytes.resize(66, 0);
    bytes.extend([0, 0, 0, 255]);
    bytes.resize(122, 0);
    bytes.extend([100, 50, 200, 128]);
    bytes
}

#[test]
fn bitmap_size_precedes_a_readable_frame_and_feed_is_retryable() {
    let data = bitmap();
    let mut decoder = Decoder::new(Format::Bmp, LIMITS);
    let prefix = decoder.feed(&data[..90], Reception::More).unwrap();
    assert_eq!(prefix.size, Some(Size { width: 1, height: 1 }));
    assert_eq!(prefix.frame_count, 0);
    assert!(prefix.frames.is_empty());

    assert_eq!(decoder.feed(&[0; 167], Reception::Complete).unwrap_err(), FeedError::InputLimit);
    let ready = decoder.feed(&data[90..], Reception::Complete).unwrap();
    assert_eq!(ready.frame_count, 1);
    assert!(!ready.failed);
    assert_eq!(ready.frames[0].bgra, [50, 25, 100, 128]);
    assert_eq!(decoder.feed(&[], Reception::More).unwrap_err(), FeedError::Finished);
}

#[test]
fn cursor_reports_hotspot_before_the_pixel_data_and_applies_its_and_mask() {
    let directory = [
        0, 0, 2, 0, 1, 0, 2, 1, 0, 0, 1, 0, 0, 0, 52, 0, 0, 0, 22, 0, 0, 0,
    ];
    let mut dib = vec![40, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24, 0];
    dib.resize(40, 0);
    dib.extend([11, 22, 33, 44, 55, 66, 0, 0, 0b01000000, 0, 0, 0]);

    let mut decoder = Decoder::new(Format::IcoOrCur, LIMITS);
    let prefix = decoder.feed(&directory, Reception::More).unwrap();
    assert_eq!(prefix.hotspot, Some((1, 0)));
    assert_eq!(prefix.frame_count, 0);
    let ready = decoder.feed(&dib, Reception::Complete).unwrap();
    assert!(!ready.failed);
    assert_eq!(ready.frames[0].bgra, [11, 22, 33, 255, 0, 0, 0, 0]);
    assert_eq!(decoder.icon_entries().unwrap()[0].hotspot, Some((1, 0)));
}
