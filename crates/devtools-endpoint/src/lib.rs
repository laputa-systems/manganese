//! The DevTools HTTP and WebSocket endpoint and the golden-box plumbing that exercises it.

pub mod canonical;
pub mod cbor;
pub mod cdp;
pub mod compression;
pub mod connection;
pub mod cookie_access;
pub mod dispatchable;
mod document_body;
mod downloads;
pub mod endpoint;
mod fetch_interception;
pub mod handler;
pub mod json;
pub mod json_parser;
pub mod launch;
pub mod local_storage;
mod lifecycle;
mod method_inventory;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod process_info;
pub mod read_buffer;
pub mod registry;
pub mod rename;
pub mod request;
pub mod response;
pub mod status;
pub mod url;
pub mod websocket;
pub mod wire;
