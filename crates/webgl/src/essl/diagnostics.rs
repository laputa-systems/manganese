#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Loc {
    pub file: i32,
    pub line: i32,
}

#[derive(Clone, Copy)]
enum Severity {
    Error,
    Warning,
}

const MAX_DIAGNOSTIC_ERRORS: usize = 256;
const MAX_DIAGNOSTIC_LOG_BYTES: usize = 65_536;

#[derive(Default)]
pub(crate) struct Diagnostics {
    log: String,
    errors: usize,
    capped: bool,
}

impl Diagnostics {
    pub(crate) fn error(&mut self, loc: Loc, reason: &str, token: &str) {
        self.errors += 1;
        if self.capped {
            return;
        }
        self.located(Severity::Error, loc, reason, token);
        if self.errors >= MAX_DIAGNOSTIC_ERRORS {
            self.capped = true;
        }
    }

    pub(crate) fn warning(&mut self, loc: Loc, reason: &str, token: &str) {
        if self.capped {
            return;
        }
        self.located(Severity::Warning, loc, reason, token);
    }

    pub(crate) fn global_error(&mut self, reason: &str) {
        self.errors += 1;
        if self.capped {
            return;
        }
        self.append(&format!("ERROR: {reason}\n"));
        if self.errors >= MAX_DIAGNOSTIC_ERRORS {
            self.capped = true;
        }
    }

    fn append(&mut self, text: &str) {
        let remaining = MAX_DIAGNOSTIC_LOG_BYTES.saturating_sub(self.log.len());
        if text.len() <= remaining {
            self.log.push_str(text);
            if self.log.len() == MAX_DIAGNOSTIC_LOG_BYTES {
                self.capped = true;
            }
        } else {
            let mut end = remaining;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            self.log.push_str(&text[..end]);
            self.capped = true;
        }
    }

    pub(crate) fn capped(&self) -> bool {
        self.capped
    }

    pub(crate) fn failed(&self) -> bool {
        self.errors != 0
    }

    pub(crate) fn into_log(self) -> String {
        self.log
    }

    fn located(&mut self, severity: Severity, loc: Loc, reason: &str, token: &str) {
        let severity = match severity {
            Severity::Error => "ERROR",
            Severity::Warning => "WARNING",
        };
        let line = if loc.line == 0 { "?".to_owned() } else { loc.line.to_string() };
        self.append(&format!("{severity}: {}:{line}: '{token}' : {reason}\n", loc.file));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_log_never_exceeds_the_cap_at_the_boundary() {
        let mut diagnostics = Diagnostics::default();
        let reason_len = MAX_DIAGNOSTIC_LOG_BYTES - "ERROR: ".len() - "\n".len();
        diagnostics.global_error(&"x".repeat(reason_len));
        assert_eq!(diagnostics.log.len(), MAX_DIAGNOSTIC_LOG_BYTES);
        assert!(diagnostics.capped() && diagnostics.failed());
        diagnostics.global_error("overflow");
        assert_eq!(diagnostics.log.len(), MAX_DIAGNOSTIC_LOG_BYTES);
        assert!(!diagnostics.log.contains("overflow"));

        let mut diagnostics = Diagnostics::default();
        diagnostics.global_error(&"y".repeat(reason_len + 10));
        assert_eq!(diagnostics.log.len(), MAX_DIAGNOSTIC_LOG_BYTES);
        assert!(diagnostics.capped());

        let mut diagnostics = Diagnostics::default();
        let base = "ERROR: 0:1: 't' : \n";
        diagnostics.error(Loc { file: 0, line: 1 }, &"a".repeat(MAX_DIAGNOSTIC_LOG_BYTES - base.len()), "t");
        assert_eq!(diagnostics.log.len(), MAX_DIAGNOSTIC_LOG_BYTES);
        assert!(diagnostics.capped());

        let mut diagnostics = Diagnostics::default();
        diagnostics.warning(Loc { file: 0, line: 1 }, &"z".repeat(10), "t");
        diagnostics.warning(Loc { file: 0, line: 1 }, &"w".repeat(MAX_DIAGNOSTIC_LOG_BYTES), "t");
        assert_eq!(diagnostics.log.len(), MAX_DIAGNOSTIC_LOG_BYTES);
        assert!(diagnostics.capped());
    }
}
