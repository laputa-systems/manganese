use icu_normalizer::{ComposingNormalizer, DecomposingNormalizer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NormalizationForm {
    NFD,
    NFC,
    NFKD,
    NFKC,
}

pub fn normalize_units(input: &[u16], form: NormalizationForm, limit: usize) -> Option<Vec<u16>> {
    let mut output = Vec::with_capacity(input.len().min(limit));
    let mut decoded = char::decode_utf16(input.iter().copied());
    loop {
        // ECMAScript preserves each lone surrogate as a normalization boundary.
        let mut boundary = None;
        let run = decoded.by_ref().map_while(|unit| match unit {
            Ok(ch) => Some(ch),
            Err(error) => {
                boundary = Some(error.unpaired_surrogate());
                None
            }
        }).fuse();
        match form {
            NormalizationForm::NFD => append(&mut output, DecomposingNormalizer::new_nfd().normalize_iter(run), limit),
            NormalizationForm::NFC => append(&mut output, ComposingNormalizer::new_nfc().normalize_iter(run), limit),
            NormalizationForm::NFKD => append(&mut output, DecomposingNormalizer::new_nfkd().normalize_iter(run), limit),
            NormalizationForm::NFKC => append(&mut output, ComposingNormalizer::new_nfkc().normalize_iter(run), limit),
        }?;
        let Some(unit) = boundary else { return Some(output) };
        if output.len() == limit {
            return None;
        }
        output.push(unit);
    }
}

fn append(output: &mut Vec<u16>, chars: impl Iterator<Item = char>, limit: usize) -> Option<()> {
    for ch in chars {
        if ch.len_utf16() > limit - output.len() {
            return None;
        }
        output.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
    }
    Some(())
}
