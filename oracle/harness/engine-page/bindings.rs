//! Compile against the pinned upstream Rust metadata, first the public
//! prescan and then the actual page, client and document parser types.

pub fn prescan(bytes: &[u8]) -> Option<&'static str> {
    libweb_rust::encoding_detection::run_prescan_byte_stream_algorithm(bytes)
}

#[cfg(embedding)]
pub use libweb_bindings_rust::page::page::CppPage;
#[cfg(embedding)]
pub use libweb_bindings_rust::page::page_client::CppPageClient;
#[cfg(embedding)]
pub use libweb_rust::html::parser::rust_html_parser_create_with_uncertain_encoding;
