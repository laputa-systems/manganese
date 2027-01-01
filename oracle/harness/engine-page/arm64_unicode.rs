// Use the LibJS overlay sources to keep the target probes in sync with the browser.
#[path = "normalization.rs"]
mod normalization;
#[path = "casing.rs"]
mod casing;

use normalization::{normalize_units, NormalizationForm};

// Called by the offline C++ probe; keep a distinct symbol in the linked PIE.
#[unsafe(no_mangle)]
pub extern "C" fn check_unicode() -> bool {
    use NormalizationForm::{NFC, NFD, NFKC, NFKD};

    let boundary = [0x0065, 0x0301, 0xd800, 0x0065, 0x0301, 0xdc00, 0xd83d, 0xde00];
    let composed = [0x00e9, 0xd800, 0x00e9, 0xdc00, 0xd83d, 0xde00];
    let greek = [0x03ac, 0x03b9];
    let el = [0x0065, 0x006c];
    let tr = [0x0074, 0x0072];
    let sigma = [0x039f, 0x03a3, 0xd800, 0x039f, 0x03a3];

    normalize_units(&boundary, NFC, 6).as_deref() == Some(composed.as_slice())
        && normalize_units(&boundary, NFC, 5).is_none()
        && normalize_units(&[0x00e9], NFD, 2).as_deref() == Some([0x0065, 0x0301].as_slice())
        && normalize_units(&[0x00e9], NFD, 1).is_none()
        && normalize_units(&[0xfb03], NFKD, 3).as_deref() == Some([0x0066, 0x0066, 0x0069].as_slice())
        && normalize_units(&[0xfb03], NFKC, 3).as_deref() == Some([0x0066, 0x0066, 0x0069].as_slice())
        && normalize_units(&[0xfb03], NFKC, 2).is_none()
        && normalize_units(&[0xd83d, 0xde00], NFC, 1).is_none()
        && casing::map_units(&greek, true, Some(&el), 2).as_deref() == Some([0x0391, 0x03aa].as_slice())
        && casing::map_units(&greek, true, None, 2).as_deref() == Some([0x0386, 0x0399].as_slice())
        && casing::map_units(&[0x03ae], true, Some(&el), 1).as_deref() == Some([0x0389].as_slice())
        && casing::map_units(&[0x03ae, 0x03c4, 0x03b1], true, Some(&el), 3).as_deref()
            == Some([0x0397, 0x03a4, 0x0391].as_slice())
        && casing::map_units(&[0x1fb3], true, Some(&el), 2).as_deref() == Some([0x0391, 0x0399].as_slice())
        && casing::map_units(&[0x1fb3], true, Some(&el), 1).is_none()
        && casing::map_units(&[0x00df], true, None, 2).as_deref() == Some([0x0053, 0x0053].as_slice())
        && casing::map_units(&[0x00df], true, None, 1).is_none()
        && casing::map_units(&[0x0049], false, Some(&tr), 1).as_deref() == Some([0x0131].as_slice())
        && casing::map_units(&[0x0049], false, None, 1).as_deref() == Some([0x0069].as_slice())
        && casing::map_units(&sigma, false, None, 5).as_deref() == Some([0x03bf, 0x03c2, 0xd800, 0x03bf, 0x03c2].as_slice())
        && casing::map_units(&sigma, false, None, 4).is_none()
        && casing::map_units(&[0xd801, 0xdc28], true, None, 2).as_deref() == Some([0xd801, 0xdc00].as_slice())
        && casing::map_units(&[0xd801, 0xdc28], true, None, 1).is_none()
}

#[cfg(test)]
mod tests {
    #[test]
    fn unicode_behavior() {
        assert!(super::check_unicode());
    }
}
