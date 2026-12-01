//! Chromium 156's initial HTTP/2 client profile.

/// Chromium's `net::RequestPriority`, in its declared order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestPriority {
    /// `THROTTLED`.
    Throttled,
    /// `IDLE`.
    Idle,
    /// `LOWEST`, which is also `net::DEFAULT_PRIORITY`.
    Lowest,
    /// `LOW`.
    Low,
    /// `MEDIUM`.
    Medium,
    /// `HIGHEST`.
    Highest,
}

impl RequestPriority {
    /// The priority a `net::URLRequest` starts with.
    pub const DEFAULT: RequestPriority = RequestPriority::Lowest;

    /// The HEADERS weight byte Chromium's HTTP/2 session writes for this
    /// priority.
    ///
    /// Chromium maps the request priority to a SPDY 3 priority and applies
    /// quiche's `Spdy3PriorityToHttp2Weight`, whose result is 1 to 256; the
    /// HTTP/2 wire field carries that value minus one.
    pub fn wire_weight(self) -> u8 {
        match self {
            RequestPriority::Throttled => 73,
            RequestPriority::Idle => 109,
            RequestPriority::Lowest => 146,
            RequestPriority::Low => 182,
            RequestPriority::Medium => 219,
            RequestPriority::Highest => 255,
        }
    }
}

/// The connection profile Chromium 156 opens an HTTP/2 session with.
///
/// The `http2` box records the same elements as wire evidence; this type is
/// the one owner the live client builds its session from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile;

impl Profile {
    /// `SETTINGS_INITIAL_WINDOW_SIZE`.
    pub const INITIAL_WINDOW_SIZE: u32 = 6_291_456;
    /// The connection target window; the peer observes
    /// [`Self::CONNECTION_WINDOW_UPDATE`] because it starts at 65,535.
    pub const CONNECTION_WINDOW_SIZE: u32 = 15_728_640;
    /// `CONNECTION_WINDOW_SIZE` minus the HTTP/2 default connection window.
    pub const CONNECTION_WINDOW_UPDATE: u32 = Self::CONNECTION_WINDOW_SIZE - 65_535;
    /// `SETTINGS_HEADER_TABLE_SIZE`.
    pub const HEADER_TABLE_SIZE: u32 = 65_536;
    /// `SETTINGS_MAX_HEADER_LIST_SIZE`.
    pub const MAX_HEADER_LIST_SIZE: u32 = 262_144;
    /// `SETTINGS_ENABLE_PUSH`.
    pub const ENABLE_PUSH: bool = false;

    pub(crate) fn apply(self, builder: &mut h2::client::Builder) {
        builder
            .header_table_size(Self::HEADER_TABLE_SIZE)
            .enable_push(Self::ENABLE_PUSH)
            .initial_window_size(Self::INITIAL_WINDOW_SIZE)
            .max_header_list_size(Self::MAX_HEADER_LIST_SIZE)
            .initial_connection_window_size(Self::CONNECTION_WINDOW_SIZE)
            .index_content_length()
            .allow_response_content_length_mismatch();
    }
}
