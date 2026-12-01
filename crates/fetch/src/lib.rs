//! The Fetch request path over Chromium's `net::URLRequest` seam: redirects and
//! method/body rewrites, referrer policy, credentials, cache modes, priority,
//! streaming uploads and cancellation, over the accepted `http-cache`,
//! `cookies` and `http1` crates.

pub mod referrer;
pub mod session;
pub mod transport;
pub mod wire;
