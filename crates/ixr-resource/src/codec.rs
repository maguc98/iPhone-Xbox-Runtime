//! Bounded standards-based compression decoders for IXR resource chunks.
//!
//! Zlib-wrapped DEFLATE is supported through flate2's pure-Rust backend.
//! Decoding always targets the caller-provided fixed output slice; no output
//! Vec is grown by this module. This is a generic codec, not a GTA archive codec.

use flate2::{Decompress, FlushDecompress, Status};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZlibError {
    InvalidStream,
    TruncatedStream,
    OutputBufferTooSmall,
    TrailingInput,
    NoProgress,
}

impl std::fmt::Display for ZlibError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidStream => f.write_str("invalid zlib/DEFLATE stream"),
            Self::TruncatedStream => f.write_str("truncated zlib/DEFLATE stream"),
            Self::OutputBufferTooSmall => f.write_str("decoded output exceeds the supplied buffer"),
            Self::TrailingInput => f.write_str("trailing bytes after zlib stream"),
            Self::NoProgress => f.write_str("zlib decoder made no progress"),
        }
    }
}

impl std::error::Error for ZlibError {}

/// Decodes exactly one zlib-wrapped DEFLATE stream into a caller-owned buffer.
///
/// The decoder rejects trailing bytes and incomplete streams. It never grows
/// the output buffer; callers must validate or conservatively bound the
/// uncompressed size before creating their DecompressionWorkspace.
pub fn decode_zlib(input: &[u8], output: &mut [u8]) -> Result<usize, ZlibError> {
    let mut decoder = Decompress::new(true);
    let status = decoder
        .decompress(input, output, FlushDecompress::Finish)
        .map_err(|_| ZlibError::InvalidStream)?;

    let consumed = usize::try_from(decoder.total_in()).map_err(|_| ZlibError::InvalidStream)?;
    let written = usize::try_from(decoder.total_out()).map_err(|_| ZlibError::InvalidStream)?;

    if status == Status::StreamEnd {
        if consumed != input.len() {
            return Err(ZlibError::TrailingInput);
        }
        return Ok(written);
    }

    if written == output.len() {
        return Err(ZlibError::OutputBufferTooSmall);
    }
    if consumed == input.len() {
        return Err(ZlibError::TruncatedStream);
    }
    Err(ZlibError::NoProgress)
}

#[cfg(test)]
mod tests {
    use super::*;

    // zlib.compress(b"Hello from IXR zlib!", level=9)
    const HELLO_ZLIB: [u8; 28] = [
        0x78, 0xda, 0xf3, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0x48, 0x2b, 0xca, 0xcf,
        0x55, 0xf0, 0x8c, 0x08, 0x52, 0xa8, 0xca, 0xc9, 0x4c, 0x52, 0x04, 0x00,
        0x49, 0xc9, 0x06, 0xce,
    ];

    #[test]
    fn decodes_zlib_stream_into_fixed_output_buffer() {
        let mut output = [0u8; 64];
        let written = decode_zlib(&HELLO_ZLIB, &mut output).unwrap();
        assert_eq!(&output[..written], b"Hello from IXR zlib!");
    }

    #[test]
    fn refuses_output_that_is_too_small() {
        let mut output = [0u8; 4];
        assert_eq!(decode_zlib(&HELLO_ZLIB, &mut output), Err(ZlibError::OutputBufferTooSmall));
    }

    #[test]
    fn rejects_truncated_stream() {
        let mut output = [0u8; 64];
        assert_eq!(
            decode_zlib(&HELLO_ZLIB[..HELLO_ZLIB.len() - 3], &mut output),
            Err(ZlibError::TruncatedStream)
        );
    }

    #[test]
    fn rejects_trailing_bytes_after_stream_end() {
        let mut input = HELLO_ZLIB.to_vec();
        input.push(0);
        let mut output = [0u8; 64];
        assert_eq!(decode_zlib(&input, &mut output), Err(ZlibError::TrailingInput));
    }

    #[test]
    fn rejects_invalid_stream_header() {
        let mut input = HELLO_ZLIB;
        input[0] = 0;
        let mut output = [0u8; 64];
        assert_eq!(decode_zlib(&input, &mut output), Err(ZlibError::InvalidStream));
    }
}
