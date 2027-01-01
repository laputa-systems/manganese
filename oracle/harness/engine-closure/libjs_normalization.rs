#[path = "../engine-page/normalization.rs"]
mod normalization;

use normalization_vectors::Form;

fn check(form: Form, source: &[u16], expected: &[u16]) {
    use normalization::NormalizationForm;
    let mapping = match form {
        Form::Nfd => NormalizationForm::NFD,
        Form::Nfc => NormalizationForm::NFC,
        Form::Nfkd => NormalizationForm::NFKD,
        Form::Nfkc => NormalizationForm::NFKC,
    };
    assert_eq!(normalization::normalize_units(source, mapping, expected.len()).as_deref(), Some(expected));
    if let Some(short) = expected.len().checked_sub(1) {
        assert_eq!(normalization::normalize_units(source, mapping, short), None);
    }
}

mod normalization_vectors;
