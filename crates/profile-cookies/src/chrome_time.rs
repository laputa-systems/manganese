use std::time::{Duration, SystemTime, UNIX_EPOCH};

const WINDOWS_TO_UNIX_EPOCH_MICROS: i64 = 11_644_473_600_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChromeTime(i64);

impl ChromeTime {
    pub const NULL: Self = Self(0);

    pub const fn from_windows_epoch_micros(micros: i64) -> Self {
        Self(micros)
    }

    pub const fn windows_epoch_micros(self) -> i64 {
        self.0
    }

    pub const fn from_unix_micros(micros: i64) -> Self {
        Self(micros + WINDOWS_TO_UNIX_EPOCH_MICROS)
    }

    pub const fn unix_micros(self) -> i64 {
        self.0 - WINDOWS_TO_UNIX_EPOCH_MICROS
    }

    pub fn from_system_time(time: SystemTime) -> Self {
        let micros = match time.duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_micros()).unwrap_or(i64::MAX - WINDOWS_TO_UNIX_EPOCH_MICROS),
            Err(before) => -i64::try_from(before.duration().as_micros()).unwrap_or(WINDOWS_TO_UNIX_EPOCH_MICROS),
        };
        Self::from_unix_micros(micros)
    }

    pub const fn is_null(self) -> bool {
        self.0 == 0
    }

    pub fn saturating_add(self, duration: Duration) -> Self {
        Self(self.0.saturating_add(i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)))
    }
}
