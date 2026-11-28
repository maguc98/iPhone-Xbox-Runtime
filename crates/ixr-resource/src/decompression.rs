//! Reusable, budgeted input/output buffers for bounded decompression.
//!
//! This module intentionally does not select a codec. A codec receives
//! immutable compressed bytes and a fixed-size mutable output slice; it
//! cannot grow that slice or silently allocate an unbounded output through
//! this interface. Callers choose capacities from validated metadata.

use ixr_memory::{MemoryBudget, MemoryReservation, ReserveError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferKind {
    Input,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceError {
    SizeOverflow,
    Budget(ReserveError),
    AllocationFailed {
        buffer: BufferKind,
        requested_bytes: usize,
    },
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SizeOverflow => f.write_str("decompression buffer size overflow"),
            Self::Budget(error) => write!(f, "{error}"),
            Self::AllocationFailed { buffer, requested_bytes } => {
                write!(f, "could not allocate {requested_bytes} bytes for {buffer:?} buffer")
            }
        }
    }
}

impl std::error::Error for WorkspaceError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError<E> {
    InputTooLarge {
        supplied_bytes: usize,
        input_capacity: usize,
    },
    Codec(E),
    OutputTooLarge {
        written_bytes: usize,
        output_capacity: usize,
    },
}

/// A pair of fixed-capacity buffers charged to one shared memory budget.
///
/// The reservation is acquired before either allocation. If either allocation
/// fails, already-created buffers and the reservation are dropped. The
/// reservation remains live until this workspace is dropped.
#[derive(Debug)]
pub struct DecompressionWorkspace {
    input: Vec<u8>,
    output: Vec<u8>,
    _reservation: MemoryReservation,
}

impl DecompressionWorkspace {
    /// Reserves and allocates fixed input and output buffers.
    ///
    /// input_capacity must bound the compressed chunk; output_capacity
    /// must be a validated upper bound for the decoded chunk. Both are
    /// included in the shared budget before memory is allocated.
    pub fn try_new(
        budget: &MemoryBudget,
        input_capacity: usize,
        output_capacity: usize,
    ) -> Result<Self, WorkspaceError> {
        let total = input_capacity
            .checked_add(output_capacity)
            .ok_or(WorkspaceError::SizeOverflow)?;

        let reservation = budget
            .try_reserve(total)
            .map_err(WorkspaceError::Budget)?;

        let input = allocate_buffer(BufferKind::Input, input_capacity)?;
        let output = allocate_buffer(BufferKind::Output, output_capacity)?;

        Ok(Self {
            input,
            output,
            _reservation: reservation,
        })
    }

    /// Mutable compressed-input buffer, suitable for a file range read.
    pub fn input_buffer_mut(&mut self) -> &mut [u8] {
        &mut self.input
    }

    /// Fixed decoded-output capacity, exposed for planning and diagnostics.
    pub fn output_capacity(&self) -> usize {
        self.output.len()
    }

    pub fn input_capacity(&self) -> usize {
        self.input.len()
    }

    pub fn reserved_bytes(&self) -> usize {
        self._reservation.bytes()
    }

    /// Runs a decoder without allowing it to grow the output allocation.
    ///
    /// input_len is the number of valid compressed bytes in the input
    /// buffer. The decoder returns the number of output bytes written. A
    /// returned size larger than the preallocated output is rejected.
    pub fn decode<E>(
        &mut self,
        input_len: usize,
        decoder: impl FnOnce(&[u8], &mut [u8]) -> Result<usize, E>,
    ) -> Result<&[u8], DecodeError<E>> {
        let Some(input) = self.input.get(..input_len) else {
            return Err(DecodeError::InputTooLarge {
                supplied_bytes: input_len,
                input_capacity: self.input.len(),
            });
        };

        let written = decoder(input, &mut self.output).map_err(DecodeError::Codec)?;
        if written > self.output.len() {
            return Err(DecodeError::OutputTooLarge {
                written_bytes: written,
                output_capacity: self.output.len(),
            });
        }

        Ok(&self.output[..written])
    }
}

fn allocate_buffer(
    buffer: BufferKind,
    requested_bytes: usize,
) -> Result<Vec<u8>, WorkspaceError> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(requested_bytes)
        .map_err(|_| WorkspaceError::AllocationFailed {
            buffer,
            requested_bytes,
        })?;
    bytes.resize(requested_bytes, 0);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_both_buffers_before_allocating_them() {
        let budget = MemoryBudget::new(32);
        let workspace = DecompressionWorkspace::try_new(&budget, 8, 24).unwrap();

        assert_eq!(workspace.input_capacity(), 8);
        assert_eq!(workspace.output_capacity(), 24);
        assert_eq!(workspace.reserved_bytes(), 32);
        assert_eq!(budget.used_bytes(), 32);
        assert_eq!(budget.peak_bytes(), 32);

        drop(workspace);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn refuses_a_workspace_that_exceeds_the_shared_budget() {
        let budget = MemoryBudget::new(31);
        let result = DecompressionWorkspace::try_new(&budget, 8, 24);

        assert!(matches!(result, Err(WorkspaceError::Budget(_))));
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn decoder_receives_only_valid_input_and_fixed_output() {
        let budget = MemoryBudget::new(64);
        let mut workspace = DecompressionWorkspace::try_new(&budget, 8, 24).unwrap();
        workspace.input_buffer_mut()[..4].copy_from_slice(b"test");

        let output = workspace
            .decode(4, |input, output| {
                assert_eq!(input, b"test");
                assert_eq!(output.len(), 24);
                output[..7].copy_from_slice(b"decoded");
                Ok::<usize, ()>(7)
            })
            .unwrap();

        assert_eq!(output, b"decoded");
        assert_eq!(budget.used_bytes(), 32);
    }

    #[test]
    fn rejects_input_length_beyond_the_preallocated_buffer() {
        let budget = MemoryBudget::new(16);
        let mut workspace = DecompressionWorkspace::try_new(&budget, 4, 12).unwrap();
        let mut called = false;

        let result = workspace.decode(5, |_, _| {
            called = true;
            Ok::<usize, ()>(0)
        });

        assert_eq!(
            result,
            Err(DecodeError::InputTooLarge {
                supplied_bytes: 5,
                input_capacity: 4,
            })
        );
        assert!(!called);
    }

    #[test]
    fn rejects_a_codec_that_reports_more_output_than_the_capacity() {
        let budget = MemoryBudget::new(16);
        let mut workspace = DecompressionWorkspace::try_new(&budget, 4, 12).unwrap();

        let result = workspace.decode(0, |_, output| {
            assert_eq!(output.len(), 12);
            Ok::<usize, ()>(13)
        });

        assert_eq!(
            result,
            Err(DecodeError::OutputTooLarge {
                written_bytes: 13,
                output_capacity: 12,
            })
        );
        assert_eq!(budget.used_bytes(), 16);
    }

    #[test]
    fn codec_errors_do_not_leak_the_workspace_reservation() {
        let budget = MemoryBudget::new(16);
        {
            let mut workspace = DecompressionWorkspace::try_new(&budget, 4, 12).unwrap();
            let result = workspace.decode(0, |_, _| Err::<usize, _>("bad stream"));
            assert_eq!(result, Err(DecodeError::Codec("bad stream")));
            assert_eq!(budget.used_bytes(), 16);
        }
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn rejects_size_addition_overflow_before_reserving() {
        let budget = MemoryBudget::new(usize::MAX);
        let result = DecompressionWorkspace::try_new(&budget, usize::MAX, 1);
        assert!(matches!(result, Err(WorkspaceError::SizeOverflow)));
        assert_eq!(budget.used_bytes(), 0);
    }
}
