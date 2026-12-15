use std::fmt::Write;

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
        if self.errors >= MAX_DIAGNOSTIC_ERRORS || self.log.len() >= MAX_DIAGNOSTIC_LOG_BYTES {
            self.capped = true;
        }
    }

    pub(crate) fn warning(&mut self, loc: Loc, reason: &str, token: &str) {
        if self.capped {
            return;
        }
        self.located(Severity::Warning, loc, reason, token);
        if self.log.len() >= MAX_DIAGNOSTIC_LOG_BYTES {
            self.capped = true;
        }
    }

    pub(crate) fn global_error(&mut self, reason: &str) {
        self.errors += 1;
        if self.capped {
            return;
        }
        writeln!(self.log, "ERROR: {reason}").expect("write to string");
        if self.errors >= MAX_DIAGNOSTIC_ERRORS || self.log.len() >= MAX_DIAGNOSTIC_LOG_BYTES {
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
        writeln!(self.log, "{severity}: {}:{line}: '{token}' : {reason}", loc.file).expect("write to string");
    }
}
