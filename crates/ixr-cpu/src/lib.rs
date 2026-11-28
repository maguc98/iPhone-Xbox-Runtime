//! Bounded x86-64 interpreter feasibility experiment.
//!
//! This is not a complete emulator, JIT compiler, Windows runtime, or game
//! compatibility layer. It implements a small instruction subset entirely in
//! safe Rust so guest semantics can be tested before selecting a larger engine.
//!
//! Implemented: 64-bit GPR MOV/ADD/SUB/CMP and logic, bounded 64-bit memory,
//! basic SSE2 XMM operations (MOVDQU/PXOR/PADDQ), NOP, branches, CALL/RET,
//! PUSH/POP and LEAVE. Calls and stack operations use RSP in bounded guest
//! memory. Full ISA coverage, AVX/AVX2, Windows ABI, exceptions, and generated
//! ARM64 code are not implemented.

#![forbid(unsafe_code)]

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

const GPR_COUNT: usize = 16;
pub const DEFAULT_MEMORY_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuError {
    InvalidInstruction { ip: u64 },
    UnsupportedInstruction { ip: u64, mnemonic: Mnemonic },
    StepLimit,
    MissingReturn,
    InvalidBranchTarget { ip: u64, target: u64 },
    MemoryOutOfBounds { ip: u64, address: u64, size: usize },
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
            Self::InvalidBranchTarget { ip, target } => {
                write!(f, "invalid x86 branch target {target:#x} from {ip:#x}")
            }
            Self::MemoryOutOfBounds { ip, address, size } => {
                write!(f, "x86 memory access {address:#x}+{size} out of bounds at {ip:#x}")
            }
        }
    }
}

impl std::error::Error for CpuError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuState {
    gpr: [u64; GPR_COUNT],
    xmm: [[u8; 16]; 16],
    rip: u64,
    zero: bool,
    carry: bool,
    sign: bool,
    overflow: bool,
    parity: bool,
    call_depth: usize,
    memory: Vec<u8>,
}

impl Default for CpuState {
    fn default() -> Self {
        let mut state = Self {
            gpr: [0; GPR_COUNT],
            xmm: [[0; 16]; 16],
            rip: 0,
            zero: false,
            carry: false,
            sign: false,
            overflow: false,
            parity: false,
            call_depth: 0,
            memory: vec![0; DEFAULT_MEMORY_SIZE],
        };
        state.gpr[4] = DEFAULT_MEMORY_SIZE as u64;
        state
    }
}

impl CpuState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn instruction_pointer(&self) -> u64 {
        self.rip
    }

    pub fn register(&self, register: Register) -> Option<u64> {
        register_index(register).map(|index| self.gpr[index])
    }

    pub fn set_register(&mut self, register: Register, value: u64) -> bool {
        let Some(index) = register_index(register) else {
            return false;
        };
        self.gpr[index] = value;
        true
    }

    pub fn rax(&self) -> u64 {
        self.gpr[0]
    }

    pub fn xmm_register(&self, register: Register) -> Option<[u8; 16]> {
        xmm_index(register).map(|index| self.xmm[index])
    }

    pub fn set_xmm_register(&mut self, register: Register, value: [u8; 16]) -> bool {
        let Some(index) = xmm_index(register) else {
            return false;
        };
        self.xmm[index] = value;
        true
    }

    pub fn memory(&self) -> &[u8] {
        &self.memory
    }

    /// Writes bytes into virtual guest memory. The address is an offset in
    /// this bounded guest-only buffer, never a host pointer.
    pub fn write_memory(&mut self, address: u64, bytes: &[u8]) -> bool {
        let Ok(start) = usize::try_from(address) else {
            return false;
        };
        let Some(end) = start.checked_add(bytes.len()) else {
            return false;
        };
        let Some(destination) = self.memory.get_mut(start..end) else {
            return false;
        };
        destination.copy_from_slice(bytes);
        true
    }
}

fn register_index(register: Register) -> Option<usize> {
    Some(match register {
        Register::RAX => 0,
        Register::RCX => 1,
        Register::RDX => 2,
        Register::RBX => 3,
        Register::RSP => 4,
        Register::RBP => 5,
        Register::RSI => 6,
        Register::RDI => 7,
        Register::R8 => 8,
        Register::R9 => 9,
        Register::R10 => 10,
        Register::R11 => 11,
        Register::R12 => 12,
        Register::R13 => 13,
        Register::R14 => 14,
        Register::R15 => 15,
        _ => return None,
    })
}

fn xmm_index(register: Register) -> Option<usize> {
    Some(match register {
        Register::XMM0 => 0,
        Register::XMM1 => 1,
        Register::XMM2 => 2,
        Register::XMM3 => 3,
        Register::XMM4 => 4,
        Register::XMM5 => 5,
        Register::XMM6 => 6,
        Register::XMM7 => 7,
        Register::XMM8 => 8,
        Register::XMM9 => 9,
        Register::XMM10 => 10,
        Register::XMM11 => 11,
        Register::XMM12 => 12,
        Register::XMM13 => 13,
        Register::XMM14 => 14,
        Register::XMM15 => 15,
        _ => return None,
    })
}

fn read_64bit_operand(
    state: &CpuState,
    instruction: &iced_x86::Instruction,
    operand: u32,
) -> Option<u64> {
    match instruction.op_kind(operand) {
        OpKind::Register => {
            let index = register_index(instruction.op_register(operand))?;
            Some(state.gpr[index])
        }
        OpKind::Immediate8to64 => Some(instruction.immediate8to64() as u64),
        OpKind::Immediate32to64 => Some(instruction.immediate32to64() as u64),
        OpKind::Immediate64 => Some(instruction.immediate64()),
        OpKind::Immediate32 => Some(instruction.immediate32() as u64),
        OpKind::Immediate16 => Some(instruction.immediate16() as u64),
        OpKind::Immediate8 => Some(instruction.immediate8() as u64),
        _ => None,
    }
}

fn memory_address(
    state: &CpuState,
    instruction: &iced_x86::Instruction,
    ip: u64,
) -> Result<u64, CpuError> {
    let base = instruction.memory_base();
    let index = instruction.memory_index();
    let mut address = instruction.memory_displacement64();

    if base == Register::RIP || base == Register::EIP {
        // iced-x86 reports the resolved absolute target for IP-relative
        // memory operands through memory_displacement64().
    } else if base != Register::None {
        let Some(base_index) = register_index(base) else {
            return Err(CpuError::UnsupportedInstruction {
                ip,
                mnemonic: instruction.mnemonic(),
            });
        };
        address = address.wrapping_add(state.gpr[base_index]);
    }

    if index != Register::None {
        let Some(index_register) = register_index(index) else {
            return Err(CpuError::UnsupportedInstruction {
                ip,
                mnemonic: instruction.mnemonic(),
            });
        };
        address = address.wrapping_add(
            state.gpr[index_register].wrapping_mul(u64::from(instruction.memory_index_scale())),
        );
    }

    Ok(address)
}

fn memory_range(
    state: &CpuState,
    ip: u64,
    address: u64,
    size: usize,
) -> Result<std::ops::Range<usize>, CpuError> {
    let start = usize::try_from(address).map_err(|_| CpuError::MemoryOutOfBounds {
        ip,
        address,
        size,
    })?;
    let end = start.checked_add(size).ok_or(CpuError::MemoryOutOfBounds {
        ip,
        address,
        size,
    })?;
    if end > state.memory.len() {
        return Err(CpuError::MemoryOutOfBounds { ip, address, size });
    }
    Ok(start..end)
}

fn load_u64(state: &CpuState, ip: u64, address: u64) -> Result<u64, CpuError> {
    let range = memory_range(state, ip, address, 8)?;
    let bytes: [u8; 8] = state.memory[range]
        .try_into()
        .expect("validated eight-byte guest memory range");
    Ok(u64::from_le_bytes(bytes))
}

fn store_u64(
    state: &mut CpuState,
    ip: u64,
    address: u64,
    value: u64,
) -> Result<(), CpuError> {
    let range = memory_range(state, ip, address, 8)?;
    state.memory[range].copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn load_xmm_memory(
    state: &CpuState,
    ip: u64,
    address: u64,
) -> Result<[u8; 16], CpuError> {
    let range = memory_range(state, ip, address, 16)?;
    let mut value = [0_u8; 16];
    value.copy_from_slice(&state.memory[range]);
    Ok(value)
}

fn store_xmm_memory(
    state: &mut CpuState,
    ip: u64,
    address: u64,
    value: &[u8; 16],
) -> Result<(), CpuError> {
    let range = memory_range(state, ip, address, 16)?;
    state.memory[range].copy_from_slice(value);
    Ok(())
}

fn read_xmm_operand(
    state: &CpuState,
    instruction: &iced_x86::Instruction,
    ip: u64,
) -> Result<[u8; 16], CpuError> {
    match instruction.op_kind(1) {
        OpKind::Register => {
            let Some(index) = xmm_index(instruction.op_register(1)) else {
                return Err(CpuError::UnsupportedInstruction {
                    ip,
                    mnemonic: instruction.mnemonic(),
                });
            };
            Ok(state.xmm[index])
        }
        OpKind::Memory => {
            if instruction.memory_size().size() != 16 {
                return Err(CpuError::UnsupportedInstruction {
                    ip,
                    mnemonic: instruction.mnemonic(),
                });
            }
            let address = memory_address(state, instruction, ip)?;
            load_xmm_memory(state, ip, address)
        }
        _ => Err(CpuError::UnsupportedInstruction {
            ip,
            mnemonic: instruction.mnemonic(),
        }),
    }
}

fn push_u64(state: &mut CpuState, ip: u64, value: u64) -> Result<(), CpuError> {
    let rsp = state.gpr[4];
    let new_rsp = rsp.checked_sub(8).ok_or(CpuError::MemoryOutOfBounds {
        ip,
        address: rsp,
        size: 8,
    })?;
    store_u64(state, ip, new_rsp, value)?;
    state.gpr[4] = new_rsp;
    Ok(())
}

fn pop_u64(state: &mut CpuState, ip: u64) -> Result<u64, CpuError> {
    let rsp = state.gpr[4];
    let value = load_u64(state, ip, rsp)?;
    let new_rsp = rsp.checked_add(8).ok_or(CpuError::MemoryOutOfBounds {
        ip,
        address: rsp,
        size: 8,
    })?;
    state.gpr[4] = new_rsp;
    Ok(value)
}

fn set_sub_flags(state: &mut CpuState, lhs: u64, rhs: u64, result: u64) {
    state.zero = result == 0;
    state.sign = (result >> 63) != 0;
    state.parity = (result as u8).count_ones().is_multiple_of(2);
    state.carry = lhs < rhs;
    state.overflow = ((lhs ^ rhs) & (lhs ^ result) & (1_u64 << 63)) != 0;
}

fn set_add_flags(state: &mut CpuState, lhs: u64, rhs: u64, result: u64) {
    state.zero = result == 0;
    state.sign = (result >> 63) != 0;
    state.parity = (result as u8).count_ones().is_multiple_of(2);
    state.carry = result < lhs;
    state.overflow = (!(lhs ^ rhs) & (lhs ^ result) & (1_u64 << 63)) != 0;
}

fn set_logic_flags(state: &mut CpuState, result: u64) {
    state.zero = result == 0;
    state.sign = (result >> 63) != 0;
    state.parity = (result as u8).count_ones().is_multiple_of(2);
    state.carry = false;
    state.overflow = false;
}

fn condition(state: &CpuState, mnemonic: Mnemonic) -> Option<bool> {
    Some(match mnemonic {
        Mnemonic::Je => state.zero,
        Mnemonic::Jne => !state.zero,
        Mnemonic::Jb => state.carry,
        Mnemonic::Jae => !state.carry,
        Mnemonic::Jbe => state.carry || state.zero,
        Mnemonic::Ja => !state.carry && !state.zero,
        Mnemonic::Jl => state.sign != state.overflow,
        Mnemonic::Jge => state.sign == state.overflow,
        Mnemonic::Jle => state.zero || state.sign != state.overflow,
        Mnemonic::Jg => !state.zero && state.sign == state.overflow,
        Mnemonic::Js => state.sign,
        Mnemonic::Jns => !state.sign,
        Mnemonic::Jo => state.overflow,
        Mnemonic::Jno => !state.overflow,
        Mnemonic::Jp => state.parity,
        Mnemonic::Jnp => !state.parity,
        _ => return None,
    })
}

/// Execute a bounded x86-64 subset in a virtual CPU state.
///
/// Supported subset:
/// - 64-bit GPR MOV/ADD/SUB/CMP/AND/OR/XOR/TEST, plus LEA
/// - 64-bit guest-memory MOV with base/index/scale/displacement addressing
/// - SSE2 XMM MOVDQU, PXOR and PADDQ (128-bit values, unaligned MOVDQU)
/// - NOP, direct JMP/Jcc, JRCXZ, LOOP/LOOPE/LOOPNE
/// - CALL/RET, register PUSH/POP and LEAVE using the bounded guest stack
///
/// Direct branches must remain inside code. Guest memory addresses are offsets
/// into CpuState's fixed-size byte vector. No host pointers are dereferenced.
/// This is still a small validation interpreter, not a complete x86-64 CPU.
pub fn execute_x86_64(
    code: &[u8],
    mut state: CpuState,
    max_steps: usize,
) -> Result<CpuState, CpuError> {
    for _ in 0..max_steps {
        let ip = state.rip;
        let offset = usize::try_from(ip).map_err(|_| CpuError::MissingReturn)?;
        let bytes = code.get(offset..).ok_or(CpuError::MissingReturn)?;
        if bytes.is_empty() {
            return Err(CpuError::MissingReturn);
        }

        let mut decoder = Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE);
        let instruction = decoder.decode();
        if instruction.is_invalid() {
            return Err(CpuError::InvalidInstruction { ip });
        }
        let next_ip = instruction.next_ip();
        let mnemonic = instruction.mnemonic();

        match mnemonic {
            Mnemonic::Movdqu
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Register
                    && xmm_index(instruction.op0_register()).is_some() =>
            {
                let dst = xmm_index(instruction.op0_register()).expect("checked XMM destination");
                state.xmm[dst] = read_xmm_operand(&state, &instruction, ip)?;
                state.rip = next_ip;
            }
            Mnemonic::Movdqu
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Memory =>
            {
                if instruction.memory_size().size() != 16 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let address = memory_address(&state, &instruction, ip)?;
                state.xmm[dst] = load_xmm_memory(&state, ip, address)?;
                state.rip = next_ip;
            }
            Mnemonic::Movdqu
                if instruction.op0_kind() == OpKind::Memory
                    && instruction.op1_kind() == OpKind::Register =>
            {
                if instruction.memory_size().size() != 16 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let Some(src) = xmm_index(instruction.op1_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let address = memory_address(&state, &instruction, ip)?;
                let value = state.xmm[src];
                store_xmm_memory(&mut state, ip, address, &value)?;
                state.rip = next_ip;
            }
            Mnemonic::Pxor | Mnemonic::Paddq
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let rhs = read_xmm_operand(&state, &instruction, ip)?;
                if mnemonic == Mnemonic::Pxor {
                    for (lhs_byte, rhs_byte) in state.xmm[dst].iter_mut().zip(rhs) {
                        *lhs_byte ^= rhs_byte;
                    }
                } else {
                    for lane in 0..2 {
                        let start = lane * 8;
                        let lhs = u64::from_le_bytes(
                            state.xmm[dst][start..start + 8]
                                .try_into()
                                .expect("fixed qword lane"),
                        );
                        let rhs = u64::from_le_bytes(
                            rhs[start..start + 8]
                                .try_into()
                                .expect("fixed qword lane"),
                        );
                        state.xmm[dst][start..start + 8]
                            .copy_from_slice(&lhs.wrapping_add(rhs).to_le_bytes());
                    }
                }
                state.rip = next_ip;
            }
            Mnemonic::Lea
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Memory =>
            {
                let Some(dst) = register_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let address = memory_address(&state, &instruction, ip)?;
                state.gpr[dst] = address;
                state.rip = next_ip;
            }
            Mnemonic::Mov
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Memory =>
            {
                if !matches!(instruction.memory_size(), iced_x86::MemorySize::UInt64 | iced_x86::MemorySize::Int64) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let Some(dst) = register_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let address = memory_address(&state, &instruction, ip)?;
                state.gpr[dst] = load_u64(&state, ip, address)?;
                state.rip = next_ip;
            }
            Mnemonic::Mov
                if instruction.op0_kind() == OpKind::Memory
                    && instruction.op1_kind() == OpKind::Register =>
            {
                if !matches!(instruction.memory_size(), iced_x86::MemorySize::UInt64 | iced_x86::MemorySize::Int64) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let Some(src) = register_index(instruction.op1_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let address = memory_address(&state, &instruction, ip)?;
                let value = state.gpr[src];
                store_u64(&mut state, ip, address, value)?;
                state.rip = next_ip;
            }
            Mnemonic::Mov if instruction.op0_kind() == OpKind::Register => {
                let Some(dst) = register_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(value) = read_64bit_operand(&state, &instruction, 1) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                state.gpr[dst] = value;
                state.rip = next_ip;
            }
            Mnemonic::And | Mnemonic::Or | Mnemonic::Xor | Mnemonic::Test
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = register_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(rhs) = read_64bit_operand(&state, &instruction, 1) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let lhs = state.gpr[dst];
                let result = match mnemonic {
                    Mnemonic::And | Mnemonic::Test => lhs & rhs,
                    Mnemonic::Or => lhs | rhs,
                    Mnemonic::Xor => lhs ^ rhs,
                    _ => unreachable!(),
                };
                set_logic_flags(&mut state, result);
                if mnemonic != Mnemonic::Test {
                    state.gpr[dst] = result;
                }
                state.rip = next_ip;
            }
            Mnemonic::Add | Mnemonic::Sub | Mnemonic::Cmp
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = register_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(rhs) = read_64bit_operand(&state, &instruction, 1) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let lhs = state.gpr[dst];
                if mnemonic == Mnemonic::Add {
                    let result = lhs.wrapping_add(rhs);
                    set_add_flags(&mut state, lhs, rhs, result);
                    state.gpr[dst] = result;
                } else {
                    let result = lhs.wrapping_sub(rhs);
                    set_sub_flags(&mut state, lhs, rhs, result);
                    if mnemonic == Mnemonic::Sub {
                        state.gpr[dst] = result;
                    }
                }
                state.rip = next_ip;
            }
            Mnemonic::Nop => state.rip = next_ip,
            Mnemonic::Jmp => {
                if instruction.op0_kind() != OpKind::NearBranch64 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                state.rip = checked_branch_target(ip, instruction.near_branch_target(), code.len())?;
            }
            Mnemonic::Jrcxz => {
                if instruction.op0_kind() != OpKind::NearBranch64 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                if state.gpr[1] == 0 {
                    state.rip =
                        checked_branch_target(ip, instruction.near_branch_target(), code.len())?;
                } else {
                    state.rip = next_ip;
                }
            }
            Mnemonic::Loop | Mnemonic::Loope | Mnemonic::Loopne => {
                if instruction.op0_kind() != OpKind::NearBranch64 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                state.gpr[1] = state.gpr[1].wrapping_sub(1);
                let should_branch = match mnemonic {
                    Mnemonic::Loop => state.gpr[1] != 0,
                    Mnemonic::Loope => state.gpr[1] != 0 && state.zero,
                    Mnemonic::Loopne => state.gpr[1] != 0 && !state.zero,
                    _ => false,
                };
                if should_branch {
                    state.rip =
                        checked_branch_target(ip, instruction.near_branch_target(), code.len())?;
                } else {
                    state.rip = next_ip;
                }
            }
            Mnemonic::Je
            | Mnemonic::Jne
            | Mnemonic::Jb
            | Mnemonic::Jae
            | Mnemonic::Jbe
            | Mnemonic::Ja
            | Mnemonic::Jl
            | Mnemonic::Jge
            | Mnemonic::Jle
            | Mnemonic::Jg
            | Mnemonic::Js
            | Mnemonic::Jns
            | Mnemonic::Jo
            | Mnemonic::Jno
            | Mnemonic::Jp
            | Mnemonic::Jnp => {
                let take = condition(&state, mnemonic).unwrap_or(false);
                if take {
                    state.rip =
                        checked_branch_target(ip, instruction.near_branch_target(), code.len())?;
                } else {
                    state.rip = next_ip;
                }
            }
            Mnemonic::Push if instruction.op0_kind() == OpKind::Register => {
                let Some(src) = register_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let value = state.gpr[src];
                push_u64(&mut state, ip, value)?;
                state.rip = next_ip;
            }
            Mnemonic::Pop if instruction.op0_kind() == OpKind::Register => {
                let Some(dst) = register_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let value = pop_u64(&mut state, ip)?;
                state.gpr[dst] = value;
                state.rip = next_ip;
            }
            Mnemonic::Call => {
                if instruction.op0_kind() != OpKind::NearBranch64 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let target =
                    checked_branch_target(ip, instruction.near_branch_target(), code.len())?;
                push_u64(&mut state, ip, next_ip)?;
                state.call_depth = state.call_depth.checked_add(1).ok_or(CpuError::StepLimit)?;
                state.rip = target;
            }
            Mnemonic::Leave => {
                let frame_pointer = state.gpr[5];
                state.gpr[4] = frame_pointer;
                let old_frame_pointer = pop_u64(&mut state, ip)?;
                state.gpr[5] = old_frame_pointer;
                state.rip = next_ip;
            }
            Mnemonic::Ret => {
                if state.call_depth == 0 {
                    state.rip = next_ip;
                    return Ok(state);
                }
                let return_ip = pop_u64(&mut state, ip)?;
                state.call_depth -= 1;
                state.rip = checked_branch_target(ip, return_ip, code.len())?;
            }
            _ => return Err(CpuError::UnsupportedInstruction { ip, mnemonic }),
        }
    }

    Err(CpuError::StepLimit)
}

fn checked_branch_target(ip: u64, target: u64, code_len: usize) -> Result<u64, CpuError> {
    if target >= code_len as u64 {
        return Err(CpuError::InvalidBranchTarget { ip, target });
    }
    Ok(target)
}

/// Backwards-compatible arithmetic smoke-test entry point.
pub fn interpret_arithmetic_probe(code: &[u8], max_steps: usize) -> Result<u64, CpuError> {
    execute_x86_64(code, CpuState::new(), max_steps).map(|state| state.rax())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADD_TWO: &[u8] = &[
        0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x48, 0x83, 0xC0, 0x02,
        0xC3,
    ];

    #[test]
    fn interprets_register_to_register_arithmetic() {
        let code = [
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xB9, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x01, 0xC8, 0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 8), Ok(44));
    }

    #[test]
    fn sign_extends_negative_immediates() {
        let code = [
            0x48, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xC0, 0xFF,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 8), Ok(0));
    }

    #[test]
    fn conditional_branch_uses_zero_flag() {
        let code = [
            0x48, 0xB8, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xF8, 0x05,
            0x75, 0x0A,
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 16), Ok(42));
    }

    #[test]
    fn direct_call_and_ret_use_virtual_return_stack() {
        let code = [
            0xE8, 0x01, 0x00, 0x00, 0x00,
            0xC3,
            0x48, 0x83, 0xC0, 0x02,
            0xC3,
        ];
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, 40));
        let result = execute_x86_64(&code, state, 16).unwrap();
        assert_eq!(result.rax(), 42);
        assert_eq!(result.instruction_pointer(), 6);
    }

    #[test]
    fn push_pop_and_call_share_the_virtual_guest_stack() {
        // call function ; ret ; function: push rcx ; add rax,2 ; pop rcx ; ret
        let code = [
            0xE8, 0x01, 0x00, 0x00, 0x00,
            0xC3,
            0x51,
            0x48, 0x83, 0xC0, 0x02,
            0x59,
            0xC3,
        ];
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, 40));
        assert!(state.set_register(Register::RCX, 0x1234));
        let original_rsp = state.register(Register::RSP).unwrap();

        let result = execute_x86_64(&code, state, 20).unwrap();
        assert_eq!(result.rax(), 42);
        assert_eq!(result.register(Register::RCX), Some(0x1234));
        assert_eq!(result.register(Register::RSP), Some(original_rsp));
        assert_eq!(result.call_depth, 0);
        assert_eq!(
            u64::from_le_bytes(result.memory()[DEFAULT_MEMORY_SIZE - 8..].try_into().unwrap()),
            5
        );
    }

    #[test]
    fn moves_between_registers_and_bounded_guest_memory() {
        let code = [
            0x48, 0xBB, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x89, 0x43, 0x08,
            0x48, 0x8B, 0x43, 0x08,
            0xC3,
        ];
        let result = execute_x86_64(&code, CpuState::new(), 16).unwrap();
        assert_eq!(result.rax(), 42);
        assert_eq!(
            u64::from_le_bytes(result.memory()[0x1008..0x1010].try_into().unwrap()),
            42
        );
    }

    #[test]
    fn sub_updates_the_destination_register() {
        // mov rax,10 ; sub rax,3 ; ret
        let code = [
            0x48, 0xB8, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xE8, 0x03,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 8), Ok(7));
    }

    #[test]
    fn unsigned_below_condition_uses_carry_flag() {
        // 1 - 2 borrows; JAE must not branch, so MOV RAX,42 executes.
        let code = [
            0x48, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xF8, 0x02,
            0x73, 0x0A,
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 16), Ok(42));
    }

    #[test]
    fn signed_greater_equal_condition_uses_overflow_and_sign_flags() {
        // INT64_MAX + 1 wraps to INT64_MIN and sets OF. JGE must branch.
        let code = [
            0x48, 0xB8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F,
            0x48, 0x83, 0xC0, 0x01,
            0x7D, 0x0A,
            0x48, 0xB8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 16), Ok(0x8000_0000_0000_0000));
    }

    #[test]
    fn indexed_guest_memory_addressing_uses_scale_and_displacement() {
        // Address = RBX + RCX*2 + 8 = 0x100E.
        let code = [
            0x48, 0xBB, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xB9, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x89, 0x44, 0x4B, 0x08,
            0x48, 0x8B, 0x44, 0x4B, 0x08,
            0xC3,
        ];
        let result = execute_x86_64(&code, CpuState::new(), 20).unwrap();
        assert_eq!(result.rax(), 42);
        assert_eq!(
            u64::from_le_bytes(result.memory()[0x100E..0x1016].try_into().unwrap()),
            42
        );
    }

    #[test]
    fn lea_calculates_scaled_index_effective_address() {
        // lea rdx,[rbx+rcx*4+0x20]
        let code = [
            0x48, 0xBB, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xB9, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x8D, 0x54, 0x8B, 0x20,
            0xC3,
        ];
        let result = execute_x86_64(&code, CpuState::new(), 12).unwrap();
        assert_eq!(result.register(Register::RDX), Some(0x102C));
    }

    #[test]
    fn executes_rbp_stack_frame_load_store_and_restores_stack() {
        // push rbp ; mov rbp,rsp ; sub rsp,16 ; mov [rbp-8],rax
        // mov rax,[rbp-8] ; mov rsp,rbp ; pop rbp ; ret
        let code = [
            0x55,
            0x48, 0x89, 0xE5,
            0x48, 0x83, 0xEC, 0x10,
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x89, 0x45, 0xF8,
            0x48, 0x8B, 0x45, 0xF8,
            0xC9,
            0xC3,
        ];
        let original_rsp = CpuState::new().register(Register::RSP).unwrap();
        let result = execute_x86_64(&code, CpuState::new(), 20).unwrap();
        assert_eq!(result.rax(), 42);
        assert_eq!(result.register(Register::RSP), Some(original_rsp));
        assert_eq!(result.register(Register::RBP), Some(0));
    }

    #[test]
    fn loop_instruction_repeats_until_rcx_reaches_zero() {
        // mov rcx,3 ; mov rax,0 ; add rax,1 ; loop add ; ret
        let code = [
            0x48, 0xB9, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xB8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xC0, 0x01,
            0xE2, 0xFA,
            0xC3,
        ];
        let result = execute_x86_64(&code, CpuState::new(), 20).unwrap();
        assert_eq!(result.rax(), 3);
        assert_eq!(result.register(Register::RCX), Some(0));
    }

    #[test]
    fn loope_and_loopne_respect_zero_flag_without_modifying_it() {
        // mov rcx,3 ; mov rax,0 ; add rax,1 ; cmp rax,rax ; loope add ; ret
        let loope = [
            0x48, 0xB9, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xB8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xC0, 0x01,
            0x48, 0x39, 0xC0,
            0xE1, 0xF7,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&loope, 24), Ok(3));

        // RBX is zero, so cmp rax,rbx keeps ZF clear and loopne repeats.
        let loopne = [
            0x48, 0xB9, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xB8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xC0, 0x01,
            0x48, 0x39, 0xD8,
            0xE0, 0xF7,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&loopne, 24), Ok(3));
    }

    #[test]
    fn jrcxz_branches_when_rcx_is_zero() {
        // mov rcx,0 ; jrcxz target ; mov rax,1 ; ret ; target: mov rax,42 ; ret
        let code = [
            0x48, 0xB9, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xE3, 0x0B,
            0x48, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC3,
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 12), Ok(42));
    }

    #[test]
    fn rejects_guest_memory_out_of_bounds() {
        let code = [
            0x48, 0xBB, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x89, 0x03,
            0xC3,
        ];
        assert!(matches!(
            execute_x86_64(&code, CpuState::new(), 16),
            Err(CpuError::MemoryOutOfBounds { address: 0xFFFF, size: 8, .. })
        ));
    }

    #[test]
    fn movdqu_and_pxor_support_unaligned_guest_memory() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x1001));
        let left: [u8; 16] = core::array::from_fn(|index| index as u8);
        let right = [0xF0_u8; 16];
        assert!(state.write_memory(0x1001, &left));
        assert!(state.write_memory(0x1011, &right));

        // movdqu xmm0,[rbx] ; movdqu xmm1,[rbx+16] ; pxor xmm0,xmm1
        // movdqu [rbx+32],xmm0 ; ret
        let code = [
            0xF3, 0x0F, 0x6F, 0x03,
            0xF3, 0x0F, 0x6F, 0x4B, 0x10,
            0x66, 0x0F, 0xEF, 0xC1,
            0xF3, 0x0F, 0x7F, 0x43, 0x20,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 16).unwrap();
        let expected: [u8; 16] = core::array::from_fn(|index| left[index] ^ right[index]);
        assert_eq!(&result.memory()[0x1021..0x1031], &expected);
        assert_eq!(result.xmm_register(Register::XMM0), Some(expected));
    }

    #[test]
    fn pxor_accepts_a_128bit_guest_memory_source() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x3000));
        assert!(state.write_memory(0x3000, &[0xAA; 16]));
        assert!(state.write_memory(0x3010, &[0x55; 16]));

        // movdqu xmm0,[rbx] ; pxor xmm0,[rbx+16] ; movdqu [rbx+32],xmm0 ; ret
        let code = [
            0xF3, 0x0F, 0x6F, 0x03,
            0x66, 0x0F, 0xEF, 0x43, 0x10,
            0xF3, 0x0F, 0x7F, 0x43, 0x20,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 12).unwrap();
        assert_eq!(&result.memory()[0x3020..0x3030], &[0xFF; 16]);
    }

    #[test]
    fn paddq_adds_two_independent_64bit_lanes() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x2000));
        let lhs = [u64::MAX, 3_u64];
        let rhs = [2_u64, 5_u64];
        let mut left_bytes = [0_u8; 16];
        let mut right_bytes = [0_u8; 16];
        left_bytes[..8].copy_from_slice(&lhs[0].to_le_bytes());
        left_bytes[8..].copy_from_slice(&lhs[1].to_le_bytes());
        right_bytes[..8].copy_from_slice(&rhs[0].to_le_bytes());
        right_bytes[8..].copy_from_slice(&rhs[1].to_le_bytes());
        assert!(state.write_memory(0x2000, &left_bytes));
        assert!(state.write_memory(0x2010, &right_bytes));

        // movdqu xmm0,[rbx] ; movdqu xmm1,[rbx+16] ; paddq xmm0,xmm1
        // movdqu [rbx+32],xmm0 ; ret
        let code = [
            0xF3, 0x0F, 0x6F, 0x03,
            0xF3, 0x0F, 0x6F, 0x4B, 0x10,
            0x66, 0x0F, 0xD4, 0xC1,
            0xF3, 0x0F, 0x7F, 0x43, 0x20,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 16).unwrap();
        let out = &result.memory()[0x2020..0x2030];
        assert_eq!(u64::from_le_bytes(out[..8].try_into().unwrap()), 1);
        assert_eq!(u64::from_le_bytes(out[8..].try_into().unwrap()), 8);
    }

    #[test]
    fn xor_sets_zero_and_even_parity_flags_for_jp() {
        // mov rax,1 ; xor rax,1 ; jp target ; mov rax,1 ; ret ; target: mov rax,42 ; ret
        let code = [
            0x48, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xF0, 0x01,
            0x7A, 0x0B,
            0x48, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC3,
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 16), Ok(42));
    }

    #[test]
    fn test_instruction_sets_flags_without_changing_destination() {
        // mov rax,42 ; mov rbx,0 ; test rax,rbx ; ret
        let code = [
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xBB, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x85, 0xD8,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 12), Ok(42));
    }

    #[test]
    fn jns_and_js_use_sign_flag() {
        // mov rax,1 ; sub rax,2 ; js target ; mov rax,1 ; ret ; target: mov rax,42 ; ret
        let code = [
            0x48, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xE8, 0x02,
            0x78, 0x0B,
            0x48, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC3,
            0x48, 0xB8, 0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC3,
        ];
        assert_eq!(interpret_arithmetic_probe(&code, 16), Ok(42));
    }

    #[test]
    fn supports_nop_and_rejects_other_unimplemented_instructions() {
        assert_eq!(interpret_arithmetic_probe(&[0x90, 0xC3], 8), Ok(0));
        assert_eq!(
            interpret_arithmetic_probe(&[0xF4], 8),
            Err(CpuError::UnsupportedInstruction { ip: 0, mnemonic: Mnemonic::Hlt })
        );
    }

    #[test]
    fn enforces_a_step_limit_and_requires_a_return() {
        assert_eq!(interpret_arithmetic_probe(ADD_TWO, 1), Err(CpuError::StepLimit));
        assert_eq!(
            interpret_arithmetic_probe(&ADD_TWO[..14], 8),
            Err(CpuError::MissingReturn)
        );
    }

    #[test]
    fn rejects_out_of_range_branches() {
        assert!(matches!(
            interpret_arithmetic_probe(&[0xEB, 0x7F, 0xC3], 8),
            Err(CpuError::InvalidBranchTarget { .. })
        ));
    }

    #[test]
    fn rejects_non_64bit_register_access_through_state_api() {
        assert_eq!(CpuState::new().register(Register::EAX), None);
        let mut state = CpuState::new();
        assert!(!state.set_register(Register::EAX, 1));
    }
}
