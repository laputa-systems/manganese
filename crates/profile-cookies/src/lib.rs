mod chrome_time;
mod cookie;
#[cfg(feature = "storage")]
mod cookie_crypto;
#[cfg(feature = "storage")]
mod cookie_store;
#[cfg(feature = "storage")]
mod stored_row;
#[cfg(all(test, feature = "storage"))]
mod tests;

#[doc(inline)]
pub use chrome_time::ChromeTime;
#[doc(inline)]
pub use cookie::{CanonicalCookie, PORT_INVALID, PORT_UNSPECIFIED, PartitionKey, Priority, SameSite, SourceScheme, SourceType, UniqueKey};
#[cfg(feature = "storage")]
#[doc(inline)]
pub use cookie_crypto::{CookieCrypto, domain_hash};
#[cfg(feature = "storage")]
#[doc(inline)]
pub use cookie_store::{
    Batch, BootstrapLimits, COMMIT_BATCH_SIZE, COMMIT_INTERVAL, COMPATIBLE_VERSION, CURRENT_VERSION, CommitProblem, CommitReport, CookieMutation, CookieStore, LoadProblem, Loaded,
    SessionCookies, StoreConfig, StoreError,
};
#[cfg(feature = "storage")]
#[doc(inline)]
pub use stored_row::{RegistrableDomain, RowProblem, StoredRow};
