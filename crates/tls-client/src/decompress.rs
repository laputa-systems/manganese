use std::io::Cursor;

use rustls::compress::{CertDecompressor, DecompressionFailed};
use rustls::enums::CertificateCompressionAlgorithm;

#[derive(Debug)]
pub(crate) struct Brotli;

pub(crate) static BROTLI: Brotli = Brotli;

impl CertDecompressor for Brotli {
    fn decompress(&self, input: &[u8], output: &mut [u8]) -> Result<(), DecompressionFailed> {
        let expected = output.len();
        let mut sink = Cursor::new(output);
        brotli::BrotliDecompress(&mut Cursor::new(input), &mut sink).map_err(|_| DecompressionFailed)?;
        match sink.position() == expected as u64 {
            true => Ok(()),
            false => Err(DecompressionFailed),
        }
    }

    fn algorithm(&self) -> CertificateCompressionAlgorithm {
        CertificateCompressionAlgorithm::Brotli
    }
}
