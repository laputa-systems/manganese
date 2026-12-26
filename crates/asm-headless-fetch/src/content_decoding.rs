pub(crate) use http_content_decoding::{Coding, InflateDecoder, decode_codings, decode_stream};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyMode { Raw, Document }

pub(crate) fn codings(headers: &[(&[u8], &[u8])]) -> Vec<Coding> {
    http_content_decoding::codings(headers, usize::MAX).unwrap_or_default()
}

pub(crate) async fn decode(mode: BodyMode, status: i32, headers: &[(&[u8], &[u8])], body: Vec<u8>) -> Result<Vec<u8>, ()> {
    if mode == BodyMode::Raw || (300..400).contains(&status) || status == 204 || status == 205 { return Ok(body); }
    if crate::download::is_download(status, headers, &crate::mime_sniffing::declared_type(headers)) { return Ok(body); }
    decode_codings(&codings(headers), body, usize::MAX).await.map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &[u8] = b"<!doctype html><title>decoded</title><p>body marker</p>";
    const GZIP: &[u8] = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03\xb3\x51\x4c\xc9\x4f\x2e\xa9\x2c\x48\x55\xc8\x28\xc9\xcd\xb1\xb3\x29\xc9\x2c\xc9\x49\xb5\x4b\x49\x4d\xce\x4f\x49\x4d\xb1\xd1\x87\x70\x6d\x0a\xec\x92\xf2\x53\x2a\x15\x72\x13\x8b\xb2\x53\x8b\x6c\xf4\x0b\xec\x00\xca\x7c\xa1\xec\x37\x00\x00\x00";
    const BR: &[u8] = b"\x1f\x36\x00\x00\x14\xa1\xd2\x3d\x65\x31\x0a\xc5\xb4\x82\xec\x3b\x38\xe4\x48\x0f\xc4\x6d\x81\xa4\x65\x54\x61\x5e\x0b\x53\xe5\x79\xe2\x4c\xea\x2d\x04\xe5\xe9\x04\xe9\xe9\xa7\x04";
    const ZSTD: &[u8] = b"\x28\xb5\x2f\xfd\x04\x58\xb9\x01\x00<!doctype html><title>decoded</title><p>body marker</p>\x99\xac\x5d\x10";

    fn zlib_stored(data: &[u8]) -> Vec<u8> {
        let len = u16::try_from(data.len()).unwrap();
        let mut bytes = vec![0x78, 0x01, 0x01];
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(&(!len).to_le_bytes());
        bytes.extend_from_slice(data);
        bytes.extend_from_slice(&zlib_rs::adler32::adler32(1, data).to_be_bytes());
        bytes
    }

    fn run(coding: &[u8], input: &[u8]) -> Result<Vec<u8>, ()> {
        smol::block_on(decode(BodyMode::Document, 200, &[(b"content-encoding", coding)], input.to_vec()))
    }

    #[test]
    fn frozen_browser_codings_and_unknown_passthrough() {
        for (coding, input) in [(b"gzip".as_slice(), GZIP), (b"x-gzip", GZIP), (b"br", BR), (b"zstd", ZSTD)] {
            assert_eq!(run(coding, input).unwrap(), HTML, "{}", String::from_utf8_lossy(coding));
        }
        let zlib = zlib_stored(HTML);
        assert_eq!(run(b"deflate", &zlib).unwrap(), HTML);
        assert_eq!(run(b"deflate", &GZIP[10..GZIP.len()-8]).unwrap(), HTML);
        assert_eq!(run(b"gzip, deflate", &zlib_stored(GZIP)).unwrap(), HTML);
        assert_eq!(run(b"unknown", GZIP).unwrap(), GZIP);
        assert_eq!(run(b"gzip, unknown", GZIP).unwrap(), GZIP);
        assert_eq!(run(b"identity", GZIP).unwrap(), GZIP);
        assert_eq!(smol::block_on(decode(BodyMode::Raw, 200, &[(b"content-encoding", b"gzip")], GZIP.to_vec())).unwrap(), GZIP);
    }

    #[test]
    fn all_persisted_codings_respect_the_decoded_byte_limit() {
        let zlib = zlib_stored(HTML);
        for (coding, input) in [(Coding::Gzip, GZIP), (Coding::Deflate, &zlib), (Coding::Brotli, BR), (Coding::Zstd, ZSTD)] {
            let decode = |limit| smol::block_on(decode_codings(&[coding], input.to_vec(), limit));
            assert!(decode(HTML.len() - 1).is_err());
            assert_eq!(decode(HTML.len()).unwrap(), HTML);
        }
    }

    #[test]
    fn a_started_decode_can_be_dropped_before_completion() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        let input = zlib_stored(&vec![b'x'; 65535]);
        let headers = [(b"content-encoding".as_slice(), b"deflate".as_slice())];
        let mut future = Box::pin(decode(BodyMode::Document, 200, &headers, input));
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(future.as_mut().poll(&mut context), Poll::Pending));
        drop(future);
    }

    #[test]
    fn zstd_truncated_compressed_block_returns_the_observed_empty_body() {
        let compressed = b"\x28\xb5\x2f\xfd\x04\x58\xed\x01\x00\x24\x03\x3c\x21\x64\x6f\x63\x74\x79\x70\x65\x20\x68\x74\x6d\x6c\x3e\x3c\x74\x69\x74\x6c\x65\x3e\x64\x65\x63\x6f\x64\x65\x64\x3c\x2f\x3c\x70\x3e\x62\x6f\x64\x79\x20\x6d\x61\x72\x6b\x65\x72\x20\x3c\x2f\x70\x3e\x02\x00\xd1\xee\x85\xd7\x05\x9b\x79\x7a\x82\x2f\xe2";
        for length in [40, 60, 69] {
            assert_eq!(run(b"zstd", &compressed[..length]).unwrap(), b"");
        }
    }

    #[test]
    fn zstd_truncated_second_block_keeps_the_first_block() {
        let compressed = b"\x28\xb5\x2f\xfd\x04\x58\xd4\x01\x00\xe4\x02\x3c\x21\x64\x6f\x63\x74\x79\x70\x65\x20\x68\x74\x6d\x6c\x3e\x3c\x74\x69\x74\x6c\x65\x3e\x64\x65\x63\x6f\x64\x65\x64\x3c\x2f\x3c\x70\x3e\x62\x6f\x64\x79\x20\x6d\x61\x72\x6b\x65\x72\x20\x02\x00\xc9\xff\x2f\xb9\x2e\xd8\xcc\x03\x6d\x00\x00\x28\x20\x3c\x2f\x70\x3e\x01\x00\xa4\xa9\x39\x10\x02\x7f\xa8\x8e\x63";
        let mut expected = b"<!doctype html><title>decoded</title><p>".to_vec();
        expected.extend_from_slice(&b"body marker ".repeat(20000));
        expected.extend_from_slice(b"</p>");
        for length in [68, 75] {
            assert_eq!(run(b"zstd", &compressed[..length]).unwrap(), &expected[..131072]);
        }
    }

    #[test]
    fn zstd_skippable_frames_preserve_following_document() {
        let skip = b"\x50\x2a\x4d\x18\x03\x00\x00\x00xyz";
        assert_eq!(run(b"zstd", &[skip.as_slice(), ZSTD].concat()).unwrap(), HTML);
        assert_eq!(run(b"zstd", &[ZSTD, skip].concat()).unwrap(), HTML);
        assert_eq!(run(b"zstd", &skip[..skip.len()-1]).unwrap(), b"");
    }

    #[test]
    fn frozen_browser_handles_truncation_checksums_and_bad_input() {
        assert!(run(b"gzip", b"not gzip").is_err());
        assert!(run(b"deflate", b"not deflate").is_err());
        assert!(run(b"br", b"not brotli").is_err());
        assert!(run(b"zstd", b"not zstd").is_err());
        assert_eq!(run(b"gzip", &GZIP[..GZIP.len()-5]).unwrap(), HTML);
        let mut bad_crc = GZIP.to_vec();
        let footer = bad_crc.len() - 8;
        bad_crc[footer..].fill(0);
        assert_eq!(run(b"gzip", &bad_crc).unwrap(), HTML);
        assert_eq!(run(b"gzip", &[GZIP, GZIP].concat()).unwrap(), HTML);
        assert_eq!(run(b"gzip", &[]).unwrap(), b"");
        assert_eq!(run(b"br", &BR[..BR.len()-4]).unwrap(), b"<!doctype html><title>decoded</title><p>body ");
        assert_eq!(run(b"zstd", &ZSTD[..ZSTD.len()-5]).unwrap(), &HTML[..HTML.len()-1]);
        assert_eq!(run(b"zstd", &[ZSTD, ZSTD].concat()).unwrap(), [HTML, HTML].concat());
    }

    #[test]
    fn deflate_replays_a_fragmented_headerless_prefix() {
        let raw = &GZIP[10..GZIP.len() - 8];
        // This stored block starts with a valid zlib header. The wrapper fails only
        // after consuming some of the fragmented block length and its complement.
        let ambiguous = b"\x78\x01\x00\xfe\xffA\x01\x01\x00\xfe\xffB";
        for (wire, expected) in [(raw.to_vec(), HTML), (zlib_stored(HTML), HTML), (ambiguous.to_vec(), b"AB")] {
            let mut decoder = InflateDecoder::deflate();
            let mut body = Vec::new();
            let mut output = [0; 4];
            for byte in wire {
                let mut input = std::slice::from_ref(&byte);
                loop {
                    let count = decoder.read(&mut input, &mut output).unwrap();
                    body.extend_from_slice(&output[..count]);
                    if input.is_empty() && count < output.len() { break; }
                }
            }
            assert_eq!(body, expected);
        }
    }

    #[test]
    fn gzip_decodes_across_every_header_boundary() {
        let gzip = b"\x1f\x8b\x08\x1e\0\0\0\0\0\x03\x03\0abcname\0note\0\0\0\x01\x03\x00\xfc\xffend";
        let mut decoder = InflateDecoder::gzip();
        let mut output = Vec::new();
        for byte in gzip {
            let mut input = std::slice::from_ref(byte);
            let mut chunk = [0; 8];
            let count = decoder.read(&mut input, &mut chunk).unwrap();
            assert!(input.is_empty());
            output.extend_from_slice(&chunk[..count]);
        }
        assert_eq!(output, b"end");
    }
}
