//! A deliberately small x86-64 interpreter feasibility experiment.
//!
//! This is not a complete emulator, JIT compiler, Windows runtime, or GTA
//! compatibility layer. It executes only a tiny, self-authored arithmetic
//! probe (MOV RAX, imm64; ADD RAX, imm8; RET) through an instruction decoder.
//! The point is to test the guest-instruction boundary on portable Rust before
//! selecting a real translation/runtime architecture.

#![forbid(unsafe_code)]

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuError {
    InvalidInstruction { ip: u64 },
    UnsupportedInstruction { ip: u64, mnemonic: Mnemonic },
    StepLimit,
    MissingReturn,
}

impl std::fmt::Display for CpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInstruction { ip } => write!(f, "invalid x86 instruction at {ip:#x}"),
            Self::UnsupportedInstruction { ip, mnemonic } => {
                write!(f, "unsupported x86 instruction {mnemonic:?} at {ip:#x}")
            }
            Self::StepLimit => f.write_str("x86 probe instruction limit reached"),
            Self::MissingReturn => f.write_str("x86 probe ended without RET"),
        }
    }
}

impl std::error::Error for CpuError {}

/// Interpret a bounded subset of x86-64 instructions used by the probe.
///
/// Supported forms:
/// - MOV RAX, imm64
/// - ADD RAX, sign-extended imm8
/// - RET
///
/// The decoder and interpreter are ordinary Rust code and do not emit or
/// execute machine code. This verifies only basic x86 instruction decoding
/// and semantics; it says nothing about full-game instruction coverage or
/// useful game performance.
pub fn interpret_arithmetic_probe(code: &[u8], max_steps: usize) -> Result<u64, CpuError> {
    let mut decoder = Decoder::new(64, code, DecoderOptions::NONE);
    let mut rax = 0_u64;

    for _ in 0..max_steps {
        if !decoder.can_decode() {
            return Err(CpuError::MissingReturn);
        }

        let instruction = decoder.decode();
        let ip = instruction.ip();

        if instruction.is_invalid() {
            return Err(CpuError::InvalidInstruction { ip });
        }

        match instruction.mnemonic() {
            Mnemonic::Mov
                if instruction.op0_register() == Register::RAX
                    && instruction.op1_kind() == OpKind::Immediate64 =>
            {
                rax = instruction.immediate64();
            }
            Mnemonic::Add
                if instruction.op0_register() == Register::RAX
                    && instruction.op1_kind() == OpKind::Immediate8to64 =>
            {
                rax = rax.wrapping_add(instruction.immediate8to64() as u64);
            }
            Mnemonic::Ret => return Ok(rax),
            mnemonic => {
                return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
            }
        }
    }

    Err(CpuError::StepLimit)
}

#[cfg(test)]
mod tests {
    use super::*;

    // mov rax, 42 ; add rax, 2 ; ret
    const ADD_TWO: &[u8] = &[
        0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x48, 0x83, 0xC0, 0x02,
        0xC3,
    ];

    #[test]
    fn interprets_a_self_authored_x86_64_arithmetic_probe() {
        assert_eq!(interpret_arithmetic_probe(ADD_TWO, 8), Ok(44));
    }

    #[test]
    fn sign_extends_negative_immediates() {
        // mov rax, 1 ; add rax, -1 ; ret
        let code = [
            0x48, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xC0, 0xFF,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 8), Ok(0));
    }

    #[test]
    fn rejects_instructions_outside_the_probe_subset() {
        // nop ; ret
        let code = [0x90, 0xC3];
        assert!(matches!(
            interpret_arithmetic_probe(&code, 8),
            Err(CpuError::UnsupportedInstruction {
                mnemonic: Mnemonic::Nop,
                ..
            })
        ));
    }

    #[test]
    fn enforces_a_step_limit() {
        assert_eq!(interpret_arithmetic_probe(ADD_TWO, 1), Err(CpuError::StepLimit));
    }

    #[test]
    fn requires_a_return_instruction() {
        assert_eq!(
            interpret_arithmetic_probe(&ADD_TWO[..14], 8),
            Err(CpuError::MissingReturn)
        );
    }
}
