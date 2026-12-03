#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct InclusionStatus {
    exclusions: u64,
    warnings: u64,
}

pub mod exclusion {
    pub const UNKNOWN_ERROR: u8 = 0;
    pub const HTTP_ONLY: u8 = 1;
    pub const SECURE_ONLY: u8 = 2;
    pub const DOMAIN_MISMATCH: u8 = 3;
    pub const NOT_ON_PATH: u8 = 4;
    pub const SAMESITE_STRICT: u8 = 5;
    pub const SAMESITE_LAX: u8 = 6;
    pub const SAMESITE_UNSPECIFIED_TREATED_AS_LAX: u8 = 7;
    pub const SAMESITE_NONE_INSECURE: u8 = 8;
    pub const USER_PREFERENCES: u8 = 9;
    pub const FAILURE_TO_STORE: u8 = 10;
    pub const NONCOOKIEABLE_SCHEME: u8 = 11;
    pub const OVERWRITE_SECURE: u8 = 12;
    pub const OVERWRITE_HTTP_ONLY: u8 = 13;
    pub const INVALID_DOMAIN: u8 = 14;
    pub const INVALID_PREFIX: u8 = 15;
    pub const INVALID_PARTITIONED: u8 = 16;
    pub const NAME_VALUE_PAIR_EXCEEDS_MAX_SIZE: u8 = 17;
    pub const ATTRIBUTE_VALUE_EXCEEDS_MAX_SIZE: u8 = 18;
    pub const DOMAIN_NON_ASCII: u8 = 19;
    pub const PORT_MISMATCH: u8 = 20;
    pub const SCHEME_MISMATCH: u8 = 21;
    pub const SHADOWING_DOMAIN: u8 = 22;
    pub const DISALLOWED_CHARACTER: u8 = 23;
    pub const THIRD_PARTY_PHASEOUT: u8 = 24;
    pub const NO_COOKIE_CONTENT: u8 = 25;
    pub const ANONYMOUS_CONTEXT: u8 = 26;
    pub const INVALID_PATH: u8 = 27;
    pub const AMBIGUOUS_SERIALIZATION: u8 = 28;
    pub const MAX: u8 = AMBIGUOUS_SERIALIZATION;
}

pub mod warning {
    pub const SAMESITE_UNSPECIFIED_CROSS_SITE_CONTEXT: u8 = 0;
    pub const SAMESITE_NONE_INSECURE: u8 = 1;
    pub const SAMESITE_UNSPECIFIED_LAX_ALLOW_UNSAFE: u8 = 2;
    pub const SECURE_ACCESS_GRANTED_NON_CRYPTOGRAPHIC: u8 = 3;
    pub const CROSS_SITE_REDIRECT_DOWNGRADE_CHANGES_INCLUSION: u8 = 4;
    pub const CROSS_SITE_REDIRECT_DOWNGRADE_CHANGES_INCLUSION_NO_INITIATOR: u8 = 5;
    pub const ATTRIBUTE_VALUE_EXCEEDS_MAX_SIZE: u8 = 6;
    pub const DOMAIN_NON_ASCII: u8 = 7;
    pub const PORT_MISMATCH: u8 = 8;
    pub const SCHEME_MISMATCH: u8 = 9;
    pub const TENTATIVELY_ALLOWING_SECURE_SOURCE_SCHEME: u8 = 10;
    pub const SHADOWING_DOMAIN: u8 = 11;
    pub const THIRD_PARTY_PHASEOUT: u8 = 12;
    pub const MAX: u8 = THIRD_PARTY_PHASEOUT;
}

impl InclusionStatus {
    /// Chromium exclusion and warning reason bitsets.
    pub fn reason_bits(&self) -> (u64, u64) { (self.exclusions, self.warnings) }
    pub fn add_exclusion(&mut self, reason: u8) {
        self.exclusions |= 1 << reason;
        self.maybe_clear_same_site_warning();
        self.maybe_clear_third_party_phaseout();
    }

    pub fn remove_exclusion(&mut self, reason: u8) {
        self.exclusions &= !(1 << reason);
    }

    pub fn has_exclusion(&self, reason: u8) -> bool {
        self.exclusions & (1 << reason) != 0
    }

    pub fn add_warning(&mut self, reason: u8) {
        self.warnings |= 1 << reason;
    }

    pub fn remove_warning(&mut self, reason: u8) {
        self.warnings &= !(1 << reason);
    }

    pub fn has_warning(&self, reason: u8) -> bool {
        self.warnings & (1 << reason) != 0
    }

    pub fn is_include(&self) -> bool {
        self.exclusions == 0
    }

    pub fn should_warn(&self) -> bool {
        self.warnings != 0
    }

    fn exclusion_reasons_without(&self, reasons: &[u8]) -> u64 {
        let mut mask = 0;
        for reason in reasons {
            mask |= 1 << reason;
        }
        self.exclusions & !mask
    }

    pub fn maybe_clear_same_site_warning(&mut self) {
        if self
            .exclusion_reasons_without(&[
                exclusion::SAMESITE_UNSPECIFIED_TREATED_AS_LAX,
                exclusion::SAMESITE_NONE_INSECURE,
            ])
            != 0
        {
            self.remove_warning(warning::SAMESITE_UNSPECIFIED_CROSS_SITE_CONTEXT);
            self.remove_warning(warning::SAMESITE_NONE_INSECURE);
            self.remove_warning(warning::SAMESITE_UNSPECIFIED_LAX_ALLOW_UNSAFE);
        }
        if !self.should_record_downgrade_metrics() {
            self.remove_warning(warning::CROSS_SITE_REDIRECT_DOWNGRADE_CHANGES_INCLUSION);
        }
    }

    fn maybe_clear_third_party_phaseout(&mut self) {
        if !self.is_include() {
            self.remove_warning(warning::THIRD_PARTY_PHASEOUT);
        }
        if self.exclusion_reasons_without(&[exclusion::THIRD_PARTY_PHASEOUT]) != 0 {
            self.remove_exclusion(exclusion::THIRD_PARTY_PHASEOUT);
        }
    }

    fn should_record_downgrade_metrics(&self) -> bool {
        self.exclusion_reasons_without(&[
            exclusion::SAMESITE_STRICT,
            exclusion::SAMESITE_LAX,
            exclusion::SAMESITE_UNSPECIFIED_TREATED_AS_LAX,
        ]) == 0
    }

    pub fn exclusions(&self) -> Vec<u8> {
        (0..=exclusion::MAX).filter(|reason| self.has_exclusion(*reason)).collect()
    }

    pub fn warnings(&self) -> Vec<u8> {
        (0..=warning::MAX).filter(|reason| self.has_warning(*reason)).collect()
    }

    pub fn describe(&self) -> String {
        let exclusions = self.exclusions().iter().map(u8::to_string).collect::<Vec<_>>().join(",");
        let warnings = self.warnings().iter().map(u8::to_string).collect::<Vec<_>>().join(",");
        format!(
            "{}|{}",
            if exclusions.is_empty() { "-" } else { &exclusions },
            if warnings.is_empty() { "-" } else { &warnings }
        )
    }
}

pub fn is_valid_cookie_name(name: &[u8]) -> bool {
    name.iter().all(|byte| !is_control_char(*byte) && *byte != b';' && *byte != b'=')
}

pub fn is_valid_cookie_value(value: &[u8]) -> bool {
    value.iter().all(|byte| !is_control_char(*byte) && *byte != b';')
}

pub fn is_control_char(byte: u8) -> bool {
    byte < 0x20 || byte == 0x7f
}

pub fn is_valid_name_value_pair(name: &[u8], value: &[u8], status: &mut InclusionStatus) -> bool {
    if name.is_empty() && value.is_empty() {
        status.add_exclusion(exclusion::NO_COOKIE_CONTENT);
        return false;
    }
    if name.len() + value.len() > 4096 {
        status.add_exclusion(exclusion::NAME_VALUE_PAIR_EXCEEDS_MAX_SIZE);
        return false;
    }
    if !is_valid_cookie_name(name) || !is_valid_cookie_value(value) {
        status.add_exclusion(exclusion::DISALLOWED_CHARACTER);
        return false;
    }
    true
}

pub fn attribute_value_has_valid_char_set(value: &[u8]) -> bool {
    is_valid_cookie_value(value)
}

pub fn attribute_value_has_valid_size(value: &[u8]) -> bool {
    value.len() <= 1024
}
