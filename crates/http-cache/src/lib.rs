//! A reimplementation of Chromium's HTTP cache over the `net::HttpCache` seam:
//! the cache key, freshness and age rules, the read/validate/write state
//! machine, Vary selection, 304 merges, stored-range service and invalidation by
//! unsafe methods.

pub mod backend;
pub mod cache;
pub mod chromium_metadata;
pub mod headers;
pub mod key;
pub mod session;
pub mod simple;
