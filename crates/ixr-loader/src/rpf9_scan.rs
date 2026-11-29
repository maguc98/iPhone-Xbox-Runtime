//! Bounded, read-only signature inventory for opaque RPF9 archive bytes.
//!
//! A hit is only a candidate location. RPF9 magic bytes do not prove a nested
//! archive boundary, and a valid zlib CMF/FLG pair does not prove that a complete
//! stream exists at that location. This module never decrypts, decompresses,
//! or rewrites archive data.

use crate::rpf9::{RPF9_HEADER_SIZE, RPF9_MAGIC};

const MAX_CHUNK_SIZE: usize = 1024 * 1024;
const MAX_CANDIDATES: usize = 4096;
const SIGNATURE_OVERLAP: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rpf9SignatureScanOptions {
    /// Maximum number of bytes to inspect after the fixed 64-byte header.
    pub max_scan_bytes: u64,
    /// Primary bytes inspected per read. Up to three look-ahead bytes are added.
    pub chunk_size: usize,
    /// Maximum candidates retained in the report.
    pub max_candidates: usize,
}

impl Default for Rpf9SignatureScanOptions {
    fn default() -> Self {
        Self {
            max_scan_bytes: 64 * 1024 * 1024,
            chunk_size: 64 * 1024,
            max_candidates: 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rpf9SignatureKind {
    /// The four RPF9 magic bytes occur in the opaque region.
    /// This is not proof of an archive boundary.
    NestedRpf9Magic,
    /// The two-byte zlib header passes CMF/FLG structural checks.
    /// The stream has not been decompressed or otherwise validated.
    ZlibHeaderCandidate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rpf9SignatureCandidate {
    pub offset: u64,
    pub kind: Rpf9SignatureKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rpf9SignatureScanReport {
    pub file_size: u64,
    pub scan_start: u64,
    pub bytes_scanned: u64,
    pub candidates: Vec<Rpf9SignatureCandidate>,
    /// True when the byte budget ended before the opaque region or the
    /// candidate capacity prevented retaining every discovered candidate.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rpf9SignatureScanError {
    FileSmallerThanHeader { file_size: u64 },
    InvalidChunkSize { supplied: usize, minimum: usize, maximum: usize },
    CandidateLimitTooLarge { supplied: usize, maximum: usize },
    ReadFailed { offset: u64, message: String },
    ShortRead { offset: u64, expected: usize, actual: usize },
}

impl core::fmt::Display for Rpf9SignatureScanError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::FileSmallerThanHeader { file_size } => write!(
                f, "RPF9 file is smaller than its fixed header: {file_size} bytes"
            ),
            Self::InvalidChunkSize { supplied, minimum, maximum } => write!(
                f, "invalid RPF9 scan chunk size {supplied}; expected {minimum}..={maximum}"
            ),
            Self::CandidateLimitTooLarge { supplied, maximum } => write!(
                f, "RPF9 candidate limit {supplied} exceeds the maximum {maximum}"
            ),
            Self::ReadFailed { offset, message } => write!(
                f, "RPF9 signature scan read failed at {offset:#x}: {message}"
            ),
            Self::ShortRead { offset, expected, actual } => write!(
                f, "RPF9 signature scan short read at {offset:#x}: expected {expected}, got {actual}"
            ),
        }
    }
}

impl std::error::Error for Rpf9SignatureScanError {}

/// Scans the opaque range [64, file_size) with caller-controlled byte and
/// memory bounds. The callback must fill the supplied buffer or return an
/// error; it should perform absolute, bounds-checked reads from the archive.
///
/// The scanner reads at most chunk_size + 3 bytes at a time. The three-byte
/// look-ahead detects four-byte RPF9 markers crossing chunk boundaries without
/// loading the complete archive. Candidates beyond max_candidates are
/// omitted and cause report.truncated to be set.
pub fn scan_rpf9_signature_ranges<F>(
    file_size: u64,
    options: Rpf9SignatureScanOptions,
    mut read_range: F,
) -> Result<Rpf9SignatureScanReport, Rpf9SignatureScanError>
where
    F: FnMut(u64, &mut [u8]) -> Result<usize, String>,
{
    let scan_start = RPF9_HEADER_SIZE as u64;
    if file_size < scan_start {
        return Err(Rpf9SignatureScanError::FileSmallerThanHeader { file_size });
    }
    if !(4..=MAX_CHUNK_SIZE).contains(&options.chunk_size) {
        return Err(Rpf9SignatureScanError::InvalidChunkSize {
            supplied: options.chunk_size,
            minimum: 4,
            maximum: MAX_CHUNK_SIZE,
        });
    }
    if options.max_candidates > MAX_CANDIDATES {
        return Err(Rpf9SignatureScanError::CandidateLimitTooLarge {
            supplied: options.max_candidates,
            maximum: MAX_CANDIDATES,
        });
    }

    let available = file_size - scan_start;
    let scan_length = available.min(options.max_scan_bytes);
    let scan_end = scan_start + scan_length;
    let mut report = Rpf9SignatureScanReport {
        file_size,
        scan_start,
        bytes_scanned: 0,
        candidates: Vec::with_capacity(options.max_candidates.min(128)),
        truncated: scan_length < available,
    };

    let mut cursor = scan_start;
    let mut buffer = vec![0u8; options.chunk_size + SIGNATURE_OVERLAP];

    while cursor < scan_end {
        let primary_len = usize::try_from(
            (scan_end - cursor).min(options.chunk_size as u64)
        ).expect("primary scan length is bounded by chunk_size");
        let tail_available = scan_end - (cursor + primary_len as u64);
        let tail_len = usize::try_from(
            tail_available.min(SIGNATURE_OVERLAP as u64)
        ).expect("signature overlap is at most three bytes");
        let read_len = primary_len + tail_len;

        let actual = read_range(cursor, &mut buffer[..read_len]).map_err(|message| {
            Rpf9SignatureScanError::ReadFailed { offset: cursor, message }
        })?;
        if actual != read_len {
            return Err(Rpf9SignatureScanError::ShortRead {
                offset: cursor,
                expected: read_len,
                actual,
            });
        }

        for index in 0..primary_len {
            let remaining = read_len - index;
            if remaining >= RPF9_MAGIC.len()
                && buffer[index..index + RPF9_MAGIC.len()] == RPF9_MAGIC
            {
                retain_candidate(
                    &mut report,
                    options.max_candidates,
                    Rpf9SignatureCandidate {
                        offset: cursor + index as u64,
                        kind: Rpf9SignatureKind::NestedRpf9Magic,
                    },
                );
            }

            if remaining >= 2 && is_zlib_header(buffer[index], buffer[index + 1]) {
                retain_candidate(
                    &mut report,
                    options.max_candidates,
                    Rpf9SignatureCandidate {
                        offset: cursor + index as u64,
                        kind: Rpf9SignatureKind::ZlibHeaderCandidate,
                    },
                );
            }
        }

        report.bytes_scanned += primary_len as u64;
        cursor += primary_len as u64;
    }

    Ok(report)
}

fn retain_candidate(
    report: &mut Rpf9SignatureScanReport,
    maximum: usize,
    candidate: Rpf9SignatureCandidate,
) {
    if report.candidates.len() < maximum {
        report.candidates.push(candidate);
    } else {
        report.truncated = true;
    }
}

/// Validates the zlib CMF/FLG bytes only. This is a cheap structural heuristic,
/// not a checksum of the compressed stream or proof that decompression succeeds.
fn is_zlib_header(cmf: u8, flg: u8) -> bool {
    let compression_method_is_deflate = cmf & 0x0f == 8;
    let window_size_is_valid = cmf >> 4 <= 7;
    let header_check_is_valid = (u16::from(cmf) * 256 + u16::from(flg)) % 31 == 0;
    compression_method_is_deflate && window_size_is_valid && header_check_is_valid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_nested_rpf9_and_zlib_candidates_across_chunk_boundaries() {
        let mut bytes = vec![0x55; 64 + 32];
        bytes[64 + 1..64 + 5].copy_from_slice(&RPF9_MAGIC);
        bytes[64 + 9] = 0x78;
        bytes[64 + 10] = 0x9C;

        let report = scan_rpf9_signature_ranges(
            bytes.len() as u64,
            Rpf9SignatureScanOptions {
                max_scan_bytes: 128,
                chunk_size: 4,
                max_candidates: 16,
            },
            |offset, output| {
                let start = offset as usize;
                output.copy_from_slice(&bytes[start..start + output.len()]);
                Ok(output.len())
            },
        ).unwrap();

        assert_eq!(report.bytes_scanned, 32);
        assert!(!report.truncated);
        assert!(report.candidates.contains(&Rpf9SignatureCandidate {
            offset: 65,
            kind: Rpf9SignatureKind::NestedRpf9Magic,
        }));
        assert!(report.candidates.contains(&Rpf9SignatureCandidate {
            offset: 73,
            kind: Rpf9SignatureKind::ZlibHeaderCandidate,
        }));
    }

    #[test]
    fn applies_byte_and_candidate_limits_without_unbounded_growth() {
        let mut bytes = vec![0x55; 64 + 128];
        for index in 0..16 {
            let at = 64 + index * 4;
            bytes[at..at + 4].copy_from_slice(&RPF9_MAGIC);
        }

        let report = scan_rpf9_signature_ranges(
            bytes.len() as u64,
            Rpf9SignatureScanOptions {
                max_scan_bytes: 48,
                chunk_size: 8,
                max_candidates: 2,
            },
            |offset, output| {
                let start = offset as usize;
                output.copy_from_slice(&bytes[start..start + output.len()]);
                Ok(output.len())
            },
        ).unwrap();

        assert_eq!(report.bytes_scanned, 48);
        assert_eq!(report.candidates.len(), 2);
        assert!(report.truncated);
    }

    #[test]
    fn rejects_invalid_limits_and_short_archives() {
        let read_nothing = |_: u64, _: &mut [u8]| Ok(0);
        assert!(matches!(
            scan_rpf9_signature_ranges(
                63, Rpf9SignatureScanOptions::default(), read_nothing,
            ),
            Err(Rpf9SignatureScanError::FileSmallerThanHeader { file_size: 63 })
        ));
        assert!(matches!(
            scan_rpf9_signature_ranges(
                64, Rpf9SignatureScanOptions { chunk_size: 3, ..Default::default() },
                read_nothing,
            ),
            Err(Rpf9SignatureScanError::InvalidChunkSize { .. })
        ));
        assert!(matches!(
            scan_rpf9_signature_ranges(
                64, Rpf9SignatureScanOptions { max_candidates: 4097, ..Default::default() },
                read_nothing,
            ),
            Err(Rpf9SignatureScanError::CandidateLimitTooLarge { .. })
        ));
    }

    #[test]
    fn zlib_candidate_requires_valid_method_window_and_header_check() {
        assert!(is_zlib_header(0x78, 0x9C));
        assert!(is_zlib_header(0x78, 0xDA));
        assert!(!is_zlib_header(0x77, 0x9C));
        assert!(!is_zlib_header(0x88, 0x9C));
        assert!(!is_zlib_header(0x78, 0x9D));
    }
}
