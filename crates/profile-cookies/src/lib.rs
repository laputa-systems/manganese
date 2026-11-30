#[path = "../../sqlite/src/chromium_config.rs"]
mod chromium_config;
#[expect(dead_code, reason = "the accepted sqlite box adapter is shared verbatim and the cookie store calls a subset")]
#[path = "../../sqlite/src/database.rs"]
mod database;
#[path = "../../sqlite/src/engine.rs"]
mod engine;
#[expect(dead_code, reason = "the accepted sqlite box adapter is shared verbatim and the cookie store calls a subset")]
#[path = "../../sqlite/src/meta_table.rs"]
mod meta_table;
#[expect(dead_code, reason = "the accepted sqlite box adapter is shared verbatim and the cookie store calls a subset")]
#[path = "../../sqlite/src/sql_value.rs"]
mod sql_value;

mod chrome_time;
mod cookie;
mod cookie_crypto;
mod cookie_store;
mod stored_row;
#[cfg(test)]
mod tests;

#[doc(inline)]
pub use chrome_time::ChromeTime;
#[doc(inline)]
pub use cookie::{CanonicalCookie, PORT_INVALID, PORT_UNSPECIFIED, PartitionKey, Priority, SameSite, SourceScheme, SourceType, UniqueKey};
#[doc(inline)]
pub use cookie_crypto::{CookieCrypto, domain_hash};
#[doc(inline)]
pub use cookie_store::{
    Batch, COMMIT_BATCH_SIZE, COMMIT_INTERVAL, COMPATIBLE_VERSION, CURRENT_VERSION, CommitProblem, CommitReport, CookieStore, LoadProblem, Loaded,
    SessionCookies, StoreConfig, StoreError,
};
#[doc(inline)]
pub use stored_row::{RegistrableDomain, RowProblem, StoredRow};
