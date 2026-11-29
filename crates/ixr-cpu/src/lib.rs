//! Bounded x86-64 interpreter feasibility experiment.
//!
//! This is not a complete emulator, JIT compiler, Windows runtime, or game
//! compatibility layer. It implements a small instruction subset entirely in
//! safe Rust so guest semantics can be tested before selecting a larger engine.
//!
//! Implemented: partial-width GPR moves, arithmetic/ADC/SBB, logic, unary/shift operations, MUL/IMUL, DIV/IDIV, CMPXCHG, CMOVcc/SETcc, XCHG/XADD, immediate and memory stack operations, bounded memory,
//! SSE2 XMM operations (integer moves, logic, packed arithmetic/shuffles/shifts, and a bounded single-precision scalar/packed subset), NOP, branches, CALL/RET,
//! PUSH/POP and LEAVE. Calls and stack operations use RSP in bounded guest
//! memory. A narrow Windows x64 integer-call entry frame can be prepared
//! (RCX/RDX/R8/R9, shadow space, stack arguments, alignment, return address).
//! Full ISA coverage, floating/vector ABI arguments, AVX/AVX2, Windows APIs,
//! exceptions, and generated ARM64 code are not implemented.

#![forbid(unsafe_code)]

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
use ixr_memory::{GuestAddressSpace, GuestMemoryAccess, GuestMemoryError, GuestPageProtection, MemoryBudget, GUEST_PAGE_SIZE};

const GPR_COUNT: usize = 16;
pub const DEFAULT_MEMORY_SIZE: usize = 64 * 1024;
pub const WINDOWS_X64_REGISTER_ARGUMENT_COUNT: usize = 4;
pub const WINDOWS_X64_SHADOW_SPACE_SIZE: usize = 32;
pub const WINDOWS_X64_STACK_ARGUMENT_OFFSET: usize = 8 + WINDOWS_X64_SHADOW_SPACE_SIZE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuError {
    InvalidInstruction { ip: u64 },
    UnsupportedInstruction { ip: u64, mnemonic: Mnemonic },
    StepLimit,
    MissingReturn,
    InvalidBranchTarget { ip: u64, target: u64 },
    MemoryOutOfBounds { ip: u64, address: u64, size: usize },
    MemoryProtectionViolation { ip: u64, address: u64, size: usize, access: GuestMemoryAccess },
    MemoryMisaligned { ip: u64, address: u64, alignment: usize },
    DivideByZero { ip: u64 },
    DivideOverflow { ip: u64 },
    MemoryAllocationFailed { requested_bytes: usize },
    CallFrameTooLarge { argument_count: usize },
    GuestCallDepthUnderflow { ip: u64 },
    UnimplementedHleCall { ip: u64 },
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
            Self::MemoryProtectionViolation { ip, address, size, access } => {
                write!(f, "x86 guest {access:?} access {address:#x}+{size} violates page protection at {ip:#x}")
            }
            Self::MemoryMisaligned { ip, address, alignment } => {
                write!(f, "x86 memory access {address:#x} is not aligned to {alignment} at {ip:#x}")
            }
            Self::DivideByZero { ip } => write!(f, "x86 division by zero at {ip:#x}"),
            Self::DivideOverflow { ip } => write!(f, "x86 division quotient overflow at {ip:#x}"),
            Self::MemoryAllocationFailed { requested_bytes } => write!(f, "could not allocate {requested_bytes} bytes for x86 guest memory"),
            Self::CallFrameTooLarge { argument_count } => write!(f, "Windows x64 call frame for {argument_count} arguments does not fit guest memory"),
            Self::GuestCallDepthUnderflow { ip } => write!(f, "guest HLE return without an active call at {ip:#x}"),
            Self::UnimplementedHleCall { ip } => write!(f, "guest reached an HLE shim without a registered API handler at {ip:#x}"),
        }
    }
}

impl std::error::Error for CpuError {}

#[derive(Debug, PartialEq, Eq)]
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
    memory: GuestAddressSpace,
    stack_top: u64,
    gs_base: u64,
}

impl Default for CpuState {
    fn default() -> Self {
        Self::try_new().expect("could not allocate default x86 guest memory")
    }
}

impl CpuState {
    /// Fallibly creates a bounded interpreter state with its default guest memory.
    pub fn try_new() -> Result<Self, CpuError> {
        let budget = MemoryBudget::new(DEFAULT_MEMORY_SIZE + DEFAULT_MEMORY_SIZE / GUEST_PAGE_SIZE);
        let mut memory = GuestAddressSpace::new();
        memory
            .map_region(&budget, 0, DEFAULT_MEMORY_SIZE)
            .map_err(|_| CpuError::MemoryAllocationFailed {
                requested_bytes: DEFAULT_MEMORY_SIZE,
            })?;
        Self::try_with_address_space(memory, DEFAULT_MEMORY_SIZE as u64)
    }

    /// Creates CPU state over Runtime-owned, budget-reserved guest regions.
    /// The initial stack pointer is the top of a mapped stack region (one byte
    /// past its final byte), not a host pointer.
    pub fn try_with_address_space(
        memory: GuestAddressSpace,
        initial_stack_pointer: u64,
    ) -> Result<Self, CpuError> {
        let stack_probe = initial_stack_pointer.checked_sub(8).ok_or(
            CpuError::MemoryOutOfBounds {
                ip: 0,
                address: initial_stack_pointer,
                size: 8,
            },
        )?;
        if !memory.contains(stack_probe, 8) {
            return Err(CpuError::MemoryOutOfBounds {
                ip: 0,
                address: stack_probe,
                size: 8,
            });
        }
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
            memory,
            stack_top: initial_stack_pointer,
            gs_base: 0,
        };
        state.gpr[4] = initial_stack_pointer;
        Ok(state)
    }

    /// Returns the owned guest address space so Runtime can retain it between
    /// bounded interpreter invocations.
    pub fn into_address_space(self) -> GuestAddressSpace {
        self.memory
    }

    pub fn guest_region_count(&self) -> usize {
        self.memory.region_count()
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn instruction_pointer(&self) -> u64 {
        self.rip
    }

    /// Sets the architectural GS base used by GS-prefixed memory operands.
    /// The base is a guest virtual address, never a host pointer.
    pub fn set_gs_base(&mut self, base: u64) {
        self.gs_base = base;
    }

    pub fn gs_base(&self) -> u64 {
        self.gs_base
    }

    /// Reads a general-purpose register at its architectural width.
    ///
    /// 32-bit aliases return only their low 32 bits; 8/16-bit aliases return
    /// their corresponding slice. This API does not expose segment or vector
    /// registers.
    pub fn register(&self, register: Register) -> Option<u64> {
        read_gpr_register(self, register)
    }

    /// Returns one of the four integer/pointer arguments in the Windows x64
    /// calling convention: RCX, RDX, R8, R9. Other indices return None.
    pub fn windows_x64_integer_argument(&self, index: usize) -> Option<u64> {
        self.gpr.get([1, 2, 8, 9].get(index).copied()?).copied()
    }

    /// Writes a general-purpose register using x86-64 alias semantics.
    ///
    /// In particular, writing EAX clears the upper half of RAX, while writing
    /// AX/AL/AH preserves the other bits of the parent register.
    pub fn set_register(&mut self, register: Register, value: u64) -> bool {
        write_gpr_register(self, register, value)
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
        self.memory.as_slice()
    }

    /// Writes bytes into virtual guest memory. The address is an offset in
    /// this bounded guest-only buffer, never a host pointer.
    pub fn write_memory(&mut self, address: u64, bytes: &[u8]) -> bool {
        self.memory.write(address, bytes).is_ok()
    }

    /// Reads guest bytes without exposing the backing host allocation.
    pub fn read_memory(&self, address: u64, output: &mut [u8]) -> bool {
        self.memory.read(address, output).is_ok()
    }

    pub fn map_guest_memory_region(
        &mut self,
        budget: &MemoryBudget,
        base_address: u64,
        size: usize,
    ) -> Result<(), CpuError> {
        self.memory.map_region(budget, base_address, size)
            .map(|_| ())
            .map_err(|error| map_guest_memory_error(self.rip, base_address, size, error))
    }

    pub fn unmap_guest_memory_region(&mut self, base_address: u64, size: usize) -> bool {
        self.memory.unmap_region(base_address, size)
    }

    pub fn guest_memory_overlaps(&self, base_address: u64, size: usize) -> bool {
        self.memory.overlaps(base_address, size)
    }

    pub fn check_guest_memory_access(
        &self,
        address: u64,
        size: usize,
        access: GuestMemoryAccess,
    ) -> Result<(), CpuError> {
        self.memory.check_access(address, size, access)
            .map_err(|error| map_guest_memory_error(self.rip, address, size, error))
    }

    pub fn protect_guest_memory_range(
        &mut self,
        address: u64,
        size: usize,
        protection: GuestPageProtection,
    ) -> Result<(), CpuError> {
        self.memory.protect_range(address, size, protection)
            .map_err(|error| map_guest_memory_error(self.rip, address, size, error))
    }

    pub fn guest_memory_protection_at(
        &self,
        address: u64,
    ) -> Result<GuestPageProtection, CpuError> {
        self.memory.protection_at(address)
            .map_err(|error| map_guest_memory_error(self.rip, address, 1, error))
    }

    /// Completes a guest CALL intercepted by an HLE dispatcher.
    /// The return address is popped from the guest stack and RAX receives the
    /// integer/pointer result according to the Windows x64 ABI.
    pub fn complete_guest_call(&mut self, return_value: u64) -> Result<(), CpuError> {
        let ip = self.rip;
        if self.call_depth == 0 {
            return Err(CpuError::GuestCallDepthUnderflow { ip });
        }
        let return_ip = pop_u64(self, ip)?;
        self.call_depth -= 1;
        self.gpr[0] = return_value;
        self.rip = return_ip;
        Ok(())
    }

    /// Prepares an interpreter entry as a Windows x64 function call.
    ///
    /// Integer/pointer arguments 1-4 are placed in RCX, RDX, R8, and R9.
    /// Argument 5 onward is placed at `[RSP + 0x28]`, `[RSP + 0x30]`, etc.
    /// The 32-byte home/shadow area is zeroed, the return address is stored at
    /// `[RSP]`, and RSP is aligned to 8 modulo 16 as required at function entry.
    /// `return_ip` is a code-relative offset inside the bytecode passed to
    /// `execute_x86_64`; the callee must return with RET. Floating-point,
    /// vector, variadic, and aggregate argument classification is not modeled.
    pub fn prepare_windows_x64_call(
        &mut self,
        entry_ip: u64,
        return_ip: u64,
        arguments: &[u64],
    ) -> Result<(), CpuError> {
        let stack_argument_count = arguments.len().saturating_sub(WINDOWS_X64_REGISTER_ARGUMENT_COUNT);
        let stack_argument_bytes = stack_argument_count
            .checked_mul(8)
            .ok_or(CpuError::CallFrameTooLarge { argument_count: arguments.len() })?;
        let frame_bytes = WINDOWS_X64_STACK_ARGUMENT_OFFSET
            .checked_add(stack_argument_bytes)
            .ok_or(CpuError::CallFrameTooLarge { argument_count: arguments.len() })?;
        let frame_bytes_u64 = u64::try_from(frame_bytes)
            .map_err(|_| CpuError::CallFrameTooLarge { argument_count: arguments.len() })?;
        let maximum_rsp = self.stack_top.checked_sub(frame_bytes_u64)
            .ok_or(CpuError::CallFrameTooLarge { argument_count: arguments.len() })?;
        let alignment_adjustment = (maximum_rsp % 16 + 8) % 16;
        let rsp = maximum_rsp.checked_sub(alignment_adjustment)
            .ok_or(CpuError::CallFrameTooLarge { argument_count: arguments.len() })?;
        if !self.memory.contains(rsp, frame_bytes) {
            return Err(CpuError::CallFrameTooLarge { argument_count: arguments.len() });
        }

        self.memory.write(rsp, &return_ip.to_le_bytes())
            .map_err(|_| CpuError::CallFrameTooLarge { argument_count: arguments.len() })?;
        let shadow_start = rsp + 8;
        self.memory.fill(shadow_start, WINDOWS_X64_SHADOW_SPACE_SIZE, 0)
            .map_err(|_| CpuError::CallFrameTooLarge { argument_count: arguments.len() })?;

        for (index, argument) in arguments.iter().skip(WINDOWS_X64_REGISTER_ARGUMENT_COUNT).enumerate() {
            let offset = WINDOWS_X64_STACK_ARGUMENT_OFFSET + index * 8;
            let start = rsp + offset as u64;
            self.memory.write(start, &argument.to_le_bytes())
                .map_err(|_| CpuError::CallFrameTooLarge { argument_count: arguments.len() })?;
        }

        for (index, register) in [Register::RCX, Register::RDX, Register::R8, Register::R9].iter().enumerate() {
            if let Some(argument) = arguments.get(index) {
                write_gpr_register(self, *register, *argument);
            }
        }

        self.gpr[4] = rsp as u64;
        self.rip = entry_ip;
        self.call_depth = 1;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GprSlice {
    index: usize,
    width: u8,
    shift: u8,
}

impl GprSlice {
    fn mask(self) -> u64 {
        if self.width == 64 {
            u64::MAX
        } else {
            (1_u64 << self.width) - 1
        }
    }
}

fn gpr_slice(register: Register) -> Option<GprSlice> {
    let (index, width, shift) = match register {
        Register::RAX => (0, 64, 0), Register::RCX => (1, 64, 0),
        Register::RDX => (2, 64, 0), Register::RBX => (3, 64, 0),
        Register::RSP => (4, 64, 0), Register::RBP => (5, 64, 0),
        Register::RSI => (6, 64, 0), Register::RDI => (7, 64, 0),
        Register::R8 => (8, 64, 0), Register::R9 => (9, 64, 0),
        Register::R10 => (10, 64, 0), Register::R11 => (11, 64, 0),
        Register::R12 => (12, 64, 0), Register::R13 => (13, 64, 0),
        Register::R14 => (14, 64, 0), Register::R15 => (15, 64, 0),

        Register::EAX => (0, 32, 0), Register::ECX => (1, 32, 0),
        Register::EDX => (2, 32, 0), Register::EBX => (3, 32, 0),
        Register::ESP => (4, 32, 0), Register::EBP => (5, 32, 0),
        Register::ESI => (6, 32, 0), Register::EDI => (7, 32, 0),
        Register::R8D => (8, 32, 0), Register::R9D => (9, 32, 0),
        Register::R10D => (10, 32, 0), Register::R11D => (11, 32, 0),
        Register::R12D => (12, 32, 0), Register::R13D => (13, 32, 0),
        Register::R14D => (14, 32, 0), Register::R15D => (15, 32, 0),

        Register::AX => (0, 16, 0), Register::CX => (1, 16, 0),
        Register::DX => (2, 16, 0), Register::BX => (3, 16, 0),
        Register::SP => (4, 16, 0), Register::BP => (5, 16, 0),
        Register::SI => (6, 16, 0), Register::DI => (7, 16, 0),
        Register::R8W => (8, 16, 0), Register::R9W => (9, 16, 0),
        Register::R10W => (10, 16, 0), Register::R11W => (11, 16, 0),
        Register::R12W => (12, 16, 0), Register::R13W => (13, 16, 0),
        Register::R14W => (14, 16, 0), Register::R15W => (15, 16, 0),

        Register::AL => (0, 8, 0), Register::CL => (1, 8, 0),
        Register::DL => (2, 8, 0), Register::BL => (3, 8, 0),
        Register::SPL => (4, 8, 0), Register::BPL => (5, 8, 0),
        Register::SIL => (6, 8, 0), Register::DIL => (7, 8, 0),
        Register::R8L => (8, 8, 0), Register::R9L => (9, 8, 0),
        Register::R10L => (10, 8, 0), Register::R11L => (11, 8, 0),
        Register::R12L => (12, 8, 0), Register::R13L => (13, 8, 0),
        Register::R14L => (14, 8, 0), Register::R15L => (15, 8, 0),

        // The legacy high-byte registers exist only without a REX prefix.
        Register::AH => (0, 8, 8), Register::CH => (1, 8, 8),
        Register::DH => (2, 8, 8), Register::BH => (3, 8, 8),
        _ => return None,
    };
    Some(GprSlice { index, width, shift })
}

fn read_gpr_register(state: &CpuState, register: Register) -> Option<u64> {
    let slice = gpr_slice(register)?;
    Some((state.gpr[slice.index] >> slice.shift) & slice.mask())
}

fn write_gpr_register(state: &mut CpuState, register: Register, value: u64) -> bool {
    let Some(slice) = gpr_slice(register) else {
        return false;
    };
    let value = value & slice.mask();
    if slice.width == 64 {
        state.gpr[slice.index] = value;
    } else if slice.width == 32 {
        // Any 32-bit GPR write zero-extends to the full 64-bit register.
        state.gpr[slice.index] = value;
    } else {
        let shifted_mask = slice.mask() << slice.shift;
        state.gpr[slice.index] =
            (state.gpr[slice.index] & !shifted_mask) | (value << slice.shift);
    }
    true
}

fn register_index(register: Register) -> Option<usize> {
    let slice = gpr_slice(register)?;
    (slice.width == 64 && slice.shift == 0).then_some(slice.index)
}

fn read_gpr_source(
    state: &CpuState,
    instruction: &iced_x86::Instruction,
    operand: u32,
    ip: u64,
) -> Result<(u64, u8), CpuError> {
    match instruction.op_kind(operand) {
        OpKind::Register => {
            let register = instruction.op_register(operand);
            let Some(slice) = gpr_slice(register) else {
                return Err(CpuError::UnsupportedInstruction {
                    ip,
                    mnemonic: instruction.mnemonic(),
                });
            };
            let value = read_gpr_register(state, register)
                .ok_or(CpuError::UnsupportedInstruction {
                    ip,
                    mnemonic: instruction.mnemonic(),
                })?;
            Ok((value, slice.width))
        }
        OpKind::Memory => {
            let size = instruction.memory_size().size() as usize;
            if !matches!(size, 1 | 2 | 4 | 8) {
                return Err(CpuError::UnsupportedInstruction {
                    ip,
                    mnemonic: instruction.mnemonic(),
                });
            }
            let address = memory_address(state, instruction, ip)?;
            Ok((load_gpr_memory(state, ip, address, size)?, (size * 8) as u8))
        }
        _ => Err(CpuError::UnsupportedInstruction {
            ip,
            mnemonic: instruction.mnemonic(),
        }),
    }
}

fn sign_extend(value: u64, source_width: u8) -> u64 {
    let mask = width_mask(source_width);
    let value = value & mask;
    let sign_bit = 1_u64 << (source_width - 1);
    if value & sign_bit != 0 { value | !mask } else { value }
}

fn division_register_pair(width: u8) -> Option<(Register, Register)> {
    Some(match width {
        8 => (Register::AL, Register::AH),
        16 => (Register::AX, Register::DX),
        32 => (Register::EAX, Register::EDX),
        64 => (Register::RAX, Register::RDX),
        _ => return None,
    })
}

fn accumulator_register(width: u8) -> Option<Register> {
    Some(match width {
        8 => Register::AL,
        16 => Register::AX,
        32 => Register::EAX,
        64 => Register::RAX,
        _ => return None,
    })
}

fn divide_gpr_pair(
    state: &mut CpuState,
    divisor: u64,
    width: u8,
    signed: bool,
    ip: u64,
) -> Result<(), CpuError> {
    let mask = width_mask(width);
    let divisor = divisor & mask;
    if divisor == 0 {
        return Err(CpuError::DivideByZero { ip });
    }
    let (low_register, high_register) =
        division_register_pair(width).ok_or(CpuError::UnsupportedInstruction {
            ip,
            mnemonic: if signed { Mnemonic::Idiv } else { Mnemonic::Div },
        })?;
    let low = read_gpr_register(state, low_register)
        .ok_or(CpuError::UnsupportedInstruction {
            ip,
            mnemonic: if signed { Mnemonic::Idiv } else { Mnemonic::Div },
        })?;
    let high = read_gpr_register(state, high_register)
        .ok_or(CpuError::UnsupportedInstruction {
            ip,
            mnemonic: if signed { Mnemonic::Idiv } else { Mnemonic::Div },
        })?;

    let (quotient, remainder) = if signed {
        let high_signed = sign_extend(high, width) as i64 as i128;
        let dividend = high_signed * (1_i128 << width) + i128::from(low & mask);
        let signed_divisor = sign_extend(divisor, width) as i64 as i128;
        let quotient = dividend
            .checked_div(signed_divisor)
            .ok_or(CpuError::DivideOverflow { ip })?;
        let remainder = dividend
            .checked_rem(signed_divisor)
            .ok_or(CpuError::DivideOverflow { ip })?;
        let min = -(1_i128 << (width - 1));
        let max = (1_i128 << (width - 1)) - 1;
        if quotient < min || quotient > max {
            return Err(CpuError::DivideOverflow { ip });
        }
        (quotient as u64 & mask, remainder as u64 & mask)
    } else {
        let dividend = (u128::from(high & mask) << width) | u128::from(low & mask);
        let unsigned_divisor = u128::from(divisor);
        let quotient = dividend / unsigned_divisor;
        let remainder = dividend % unsigned_divisor;
        if quotient > u128::from(mask) {
            return Err(CpuError::DivideOverflow { ip });
        }
        (quotient as u64, remainder as u64)
    };

    write_gpr_register(state, low_register, quotient);
    write_gpr_register(state, high_register, remainder);
    // Arithmetic flags are undefined after DIV/IDIV and are left unchanged.
    Ok(())
}

fn read_gpr_operand(
    state: &CpuState,
    instruction: &iced_x86::Instruction,
    operand: u32,
    width: u8,
) -> Option<u64> {
    let value = match instruction.op_kind(operand) {
        OpKind::Register => {
            let register = instruction.op_register(operand);
            let slice = gpr_slice(register)?;
            if slice.width != width {
                return None;
            }
            read_gpr_register(state, register)?
        }
        OpKind::Immediate8to16 => instruction.immediate8to16() as i64 as u64,
        OpKind::Immediate8to32 => instruction.immediate8to32() as i64 as u64,
        OpKind::Immediate8to64 => instruction.immediate8to64() as u64,
        OpKind::Immediate32to64 => instruction.immediate32to64() as u64,
        OpKind::Immediate8 => instruction.immediate8() as u64,
        OpKind::Immediate16 => instruction.immediate16() as u64,
        OpKind::Immediate32 => instruction.immediate32() as u64,
        OpKind::Immediate64 => instruction.immediate64(),
        _ => return None,
    };
    let mask = if width == 64 { u64::MAX } else { (1_u64 << width) - 1 };
    Some(value & mask)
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

    // In 64-bit mode DS/ES/SS/CS bases are ignored, while FS and GS retain
    // their architectural bases. GS is currently the only modeled base.
    if instruction.memory_segment() == Register::GS {
        address = address.wrapping_add(state.gs_base);
    }

    Ok(address)
}

fn aligned_memory_address(
    state: &CpuState,
    instruction: &iced_x86::Instruction,
    ip: u64,
    alignment: usize,
) -> Result<u64, CpuError> {
    let address = memory_address(state, instruction, ip)?;
    if address % alignment as u64 != 0 {
        return Err(CpuError::MemoryMisaligned { ip, address, alignment });
    }
    Ok(address)
}

fn memory_range(
    state: &CpuState,
    ip: u64,
    address: u64,
    size: usize,
) -> Result<u64, CpuError> {
    if !state.memory.contains(address, size) {
        return Err(CpuError::MemoryOutOfBounds { ip, address, size });
    }
    Ok(address)
}

fn map_guest_memory_error(
    ip: u64,
    address: u64,
    size: usize,
    error: GuestMemoryError,
) -> CpuError {
    match error {
        GuestMemoryError::ProtectionViolation { access, .. } => {
            CpuError::MemoryProtectionViolation { ip, address, size, access }
        }
        _ => CpuError::MemoryOutOfBounds { ip, address, size },
    }
}

fn read_guest_memory(
    state: &CpuState,
    ip: u64,
    address: u64,
    output: &mut [u8],
) -> Result<(), CpuError> {
    state.memory.read(address, output)
        .map_err(|error| map_guest_memory_error(ip, address, output.len(), error))
}

fn fetch_guest_memory(
    state: &CpuState,
    ip: u64,
    address: u64,
    output: &mut [u8],
) -> Result<(), CpuError> {
    state.memory.fetch(address, output)
        .map_err(|error| map_guest_memory_error(ip, address, output.len(), error))
}

fn write_guest_memory(
    state: &mut CpuState,
    ip: u64,
    address: u64,
    input: &[u8],
) -> Result<(), CpuError> {
    let size = input.len();
    state.memory.write(address, input)
        .map_err(|error| map_guest_memory_error(ip, address, size, error))
}

fn load_u64(state: &CpuState, ip: u64, address: u64) -> Result<u64, CpuError> {
    let address = memory_range(state, ip, address, 8)?;
    let mut bytes = [0_u8; 8];
    read_guest_memory(state, ip, address, &mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn store_u64(
    state: &mut CpuState,
    ip: u64,
    address: u64,
    value: u64,
) -> Result<(), CpuError> {
    let address = memory_range(state, ip, address, 8)?;
    write_guest_memory(state, ip, address, &value.to_le_bytes())
}

fn load_gpr_memory(
    state: &CpuState,
    ip: u64,
    address: u64,
    size: usize,
) -> Result<u64, CpuError> {
    let address = memory_range(state, ip, address, size)?;
    let mut bytes = [0_u8; 8];
    read_guest_memory(state, ip, address, &mut bytes[..size])?;
    let mut value = 0_u64;
    for (byte_index, byte) in bytes[..size].iter().enumerate() {
        value |= u64::from(*byte) << (byte_index * 8);
    }
    Ok(value)
}

fn store_gpr_memory(
    state: &mut CpuState,
    ip: u64,
    address: u64,
    size: usize,
    value: u64,
) -> Result<(), CpuError> {
    let address = memory_range(state, ip, address, size)?;
    write_guest_memory(state, ip, address, &value.to_le_bytes()[..size])
}

fn load_xmm_memory(
    state: &CpuState,
    ip: u64,
    address: u64,
) -> Result<[u8; 16], CpuError> {
    let address = memory_range(state, ip, address, 16)?;
    let mut value = [0_u8; 16];
    read_guest_memory(state, ip, address, &mut value)?;
    Ok(value)
}

fn store_xmm_memory(
    state: &mut CpuState,
    ip: u64,
    address: u64,
    value: &[u8; 16],
) -> Result<(), CpuError> {
    let address = memory_range(state, ip, address, 16)?;
    write_guest_memory(state, ip, address, value)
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

fn read_scalar_f32_source(
    state: &CpuState,
    instruction: &iced_x86::Instruction,
    ip: u64,
) -> Result<u32, CpuError> {
    match instruction.op_kind(1) {
        OpKind::Register => {
            let Some(index) = xmm_index(instruction.op_register(1)) else {
                return Err(CpuError::UnsupportedInstruction {
                    ip,
                    mnemonic: instruction.mnemonic(),
                });
            };
            Ok(u32::from_le_bytes(
                state.xmm[index][..4]
                    .try_into()
                    .expect("fixed scalar XMM lane"),
            ))
        }
        OpKind::Memory => {
            if instruction.memory_size().size() != 4 {
                return Err(CpuError::UnsupportedInstruction {
                    ip,
                    mnemonic: instruction.mnemonic(),
                });
            }
            let address = memory_address(state, instruction, ip)?;
            Ok(load_gpr_memory(state, ip, address, 4)? as u32)
        }
        _ => Err(CpuError::UnsupportedInstruction {
            ip,
            mnemonic: instruction.mnemonic(),
        }),
    }
}

fn float_min_max(mnemonic: Mnemonic, lhs: f32, rhs: f32) -> f32 {
    // MINPS/MINSS and MAXPS/MAXSS select the source operand when either
    // operand is NaN or when the values compare equal (including signed zero).
    match mnemonic {
        Mnemonic::Minps | Mnemonic::Minss => {
            if lhs.is_nan() || rhs.is_nan() || lhs == rhs || lhs > rhs { rhs } else { lhs }
        }
        Mnemonic::Maxps | Mnemonic::Maxss => {
            if lhs.is_nan() || rhs.is_nan() || lhs == rhs || lhs < rhs { rhs } else { lhs }
        }
        _ => rhs,
    }
}

fn apply_f32_operation(mnemonic: Mnemonic, lhs: f32, rhs: f32) -> f32 {
    match mnemonic {
        Mnemonic::Addps | Mnemonic::Addss => lhs + rhs,
        Mnemonic::Subps | Mnemonic::Subss => lhs - rhs,
        Mnemonic::Mulps | Mnemonic::Mulss => lhs * rhs,
        Mnemonic::Divps | Mnemonic::Divss => lhs / rhs,
        Mnemonic::Sqrtps | Mnemonic::Sqrtss => rhs.sqrt(),
        Mnemonic::Minps | Mnemonic::Minss | Mnemonic::Maxps | Mnemonic::Maxss => {
            float_min_max(mnemonic, lhs, rhs)
        }
        _ => rhs,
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

fn width_mask(width: u8) -> u64 {
    if width == 64 { u64::MAX } else { (1_u64 << width) - 1 }
}

fn set_sub_flags_width(state: &mut CpuState, lhs: u64, rhs: u64, result: u64, width: u8) {
    let mask = width_mask(width);
    let sign_bit = 1_u64 << (width - 1);
    let lhs = lhs & mask;
    let rhs = rhs & mask;
    let result = result & mask;
    state.zero = result == 0;
    state.sign = (result & sign_bit) != 0;
    state.parity = (result as u8).count_ones().is_multiple_of(2);
    state.carry = lhs < rhs;
    state.overflow = ((lhs ^ rhs) & (lhs ^ result) & sign_bit) != 0;
}

fn set_add_flags_width(state: &mut CpuState, lhs: u64, rhs: u64, result: u64, width: u8) {
    let mask = width_mask(width);
    let sign_bit = 1_u64 << (width - 1);
    let lhs = lhs & mask;
    let rhs = rhs & mask;
    let result = result & mask;
    state.zero = result == 0;
    state.sign = (result & sign_bit) != 0;
    state.parity = (result as u8).count_ones().is_multiple_of(2);
    state.carry = (lhs as u128 + rhs as u128) > mask as u128;
    state.overflow = (!(lhs ^ rhs) & (lhs ^ result) & sign_bit) != 0;
}

fn set_adc_flags_width(
    state: &mut CpuState,
    lhs: u64,
    rhs: u64,
    carry_in: bool,
    result: u64,
    width: u8,
) {
    let mask = width_mask(width);
    let sign_bit = 1_u64 << (width - 1);
    let lhs = lhs & mask;
    let rhs = rhs & mask;
    let result = result & mask;
    let carry_value = carry_in as u128;
    let full_sum = u128::from(lhs) + u128::from(rhs) + carry_value;
    let signed_lhs = sign_extend(lhs, width) as i64 as i128;
    let signed_rhs = sign_extend(rhs, width) as i64 as i128;
    let signed_sum = signed_lhs + signed_rhs + carry_in as i128;
    let min = -(1_i128 << (width - 1));
    let max = (1_i128 << (width - 1)) - 1;

    state.zero = result == 0;
    state.sign = (result & sign_bit) != 0;
    state.parity = (result as u8).count_ones().is_multiple_of(2);
    state.carry = full_sum > u128::from(mask);
    state.overflow = signed_sum < min || signed_sum > max;
}

fn set_sbb_flags_width(
    state: &mut CpuState,
    lhs: u64,
    rhs: u64,
    borrow_in: bool,
    result: u64,
    width: u8,
) {
    let mask = width_mask(width);
    let sign_bit = 1_u64 << (width - 1);
    let lhs = lhs & mask;
    let rhs = rhs & mask;
    let result = result & mask;
    let subtrahend = u128::from(rhs) + borrow_in as u128;
    let signed_lhs = sign_extend(lhs, width) as i64 as i128;
    let signed_rhs = sign_extend(rhs, width) as i64 as i128;
    let signed_difference = signed_lhs - signed_rhs - borrow_in as i128;
    let min = -(1_i128 << (width - 1));
    let max = (1_i128 << (width - 1)) - 1;

    state.zero = result == 0;
    state.sign = (result & sign_bit) != 0;
    state.parity = (result as u8).count_ones().is_multiple_of(2);
    state.carry = u128::from(lhs) < subtrahend;
    state.overflow = signed_difference < min || signed_difference > max;
}

fn set_logic_flags_width(state: &mut CpuState, result: u64, width: u8) {
    let result = result & width_mask(width);
    state.zero = result == 0;
    state.sign = (result & (1_u64 << (width - 1))) != 0;
    state.parity = (result as u8).count_ones().is_multiple_of(2);
    state.carry = false;
    state.overflow = false;
}

fn read_shift_count(
    state: &CpuState,
    instruction: &iced_x86::Instruction,
    ip: u64,
) -> Result<u8, CpuError> {
    match instruction.op_kind(1) {
        OpKind::Immediate8 => Ok(instruction.immediate8()),
        OpKind::Register if instruction.op_register(1) == Register::CL => {
            read_gpr_register(state, Register::CL)
                .map(|value| value as u8)
                .ok_or(CpuError::UnsupportedInstruction {
                    ip,
                    mnemonic: instruction.mnemonic(),
                })
        }
        _ => Err(CpuError::UnsupportedInstruction {
            ip,
            mnemonic: instruction.mnemonic(),
        }),
    }
}

fn shift_gpr_result(
    state: &mut CpuState,
    mnemonic: Mnemonic,
    lhs: u64,
    width: u8,
    raw_count: u8,
    ip: u64,
) -> Result<u64, CpuError> {
    let count_mask = if width == 64 { 0x3F } else { 0x1F };
    let count = raw_count & count_mask;
    let mask = width_mask(width);
    let lhs = lhs & mask;

    // A zero count leaves both the destination and all flags unchanged.
    if count == 0 {
        return Ok(lhs);
    }
    // OF is architecturally undefined for multi-bit shifts; normalize it to
    // false for deterministic behavior. CF is defined for count == width and
    // undefined above width, where this interpreter normalizes it to false.
    let sign_bit = 1_u64 << (width - 1);
    let (result, carry, overflow) = match mnemonic {
        Mnemonic::Shl => {
            let carry = if count <= width {
                ((lhs >> (width - count)) & 1) != 0
            } else {
                false
            };
            let result = if count >= width {
                0
            } else {
                lhs.wrapping_shl(u32::from(count)) & mask
            };
            let overflow = if count == 1 {
                ((result & sign_bit) != 0) ^ carry
            } else {
                false
            };
            (result, carry, overflow)
        }
        Mnemonic::Shr => {
            let carry = if count <= width {
                ((lhs >> (count - 1)) & 1) != 0
            } else {
                false
            };
            let result = if count >= width { 0 } else { lhs >> count };
            let overflow = if count == 1 { (lhs & sign_bit) != 0 } else { false };
            (result, carry, overflow)
        }
        Mnemonic::Sar => {
            let signed_value = sign_extend(lhs, width) as i64;
            let carry = if count <= width {
                ((lhs >> (count - 1)) & 1) != 0
            } else {
                (lhs & sign_bit) != 0
            };
            let result = if count >= width {
                if (lhs & sign_bit) != 0 { mask } else { 0 }
            } else {
                (signed_value >> count) as u64 & mask
            };
            (result, carry, false)
        }
        _ => return Err(CpuError::UnsupportedInstruction { ip, mnemonic }),
    };

    state.zero = result == 0;
    state.sign = (result & sign_bit) != 0;
    state.parity = (result as u8).count_ones().is_multiple_of(2);
    state.carry = carry;
    state.overflow = overflow;
    Ok(result)
}

fn unary_gpr_result(
    state: &mut CpuState,
    mnemonic: Mnemonic,
    lhs: u64,
    width: u8,
) -> Option<u64> {
    let mask = width_mask(width);
    let result = match mnemonic {
        Mnemonic::Inc => {
            let carry = state.carry;
            let result = lhs.wrapping_add(1) & mask;
            set_add_flags_width(state, lhs, 1, result, width);
            state.carry = carry;
            result
        }
        Mnemonic::Dec => {
            let carry = state.carry;
            let result = lhs.wrapping_sub(1) & mask;
            set_sub_flags_width(state, lhs, 1, result, width);
            state.carry = carry;
            result
        }
        Mnemonic::Neg => {
            let result = 0_u64.wrapping_sub(lhs) & mask;
            set_sub_flags_width(state, 0, lhs, result, width);
            result
        }
        Mnemonic::Not => !lhs & mask,
        _ => return None,
    };
    Some(result)
}

fn condition(state: &CpuState, mnemonic: Mnemonic) -> Option<bool> {
    Some(match mnemonic {
        Mnemonic::Je | Mnemonic::Cmove | Mnemonic::Sete => state.zero,
        Mnemonic::Jne | Mnemonic::Cmovne | Mnemonic::Setne => !state.zero,
        Mnemonic::Jb | Mnemonic::Cmovb | Mnemonic::Setb => state.carry,
        Mnemonic::Jae | Mnemonic::Cmovae | Mnemonic::Setae => !state.carry,
        Mnemonic::Jbe | Mnemonic::Cmovbe | Mnemonic::Setbe => state.carry || state.zero,
        Mnemonic::Ja | Mnemonic::Cmova | Mnemonic::Seta => !state.carry && !state.zero,
        Mnemonic::Jl | Mnemonic::Cmovl | Mnemonic::Setl => state.sign != state.overflow,
        Mnemonic::Jge | Mnemonic::Cmovge | Mnemonic::Setge => state.sign == state.overflow,
        Mnemonic::Jle | Mnemonic::Cmovle | Mnemonic::Setle => {
            state.zero || state.sign != state.overflow
        }
        Mnemonic::Jg | Mnemonic::Cmovg | Mnemonic::Setg => {
            !state.zero && state.sign == state.overflow
        }
        Mnemonic::Js | Mnemonic::Cmovs | Mnemonic::Sets => state.sign,
        Mnemonic::Jns | Mnemonic::Cmovns | Mnemonic::Setns => !state.sign,
        Mnemonic::Jo | Mnemonic::Cmovo | Mnemonic::Seto => state.overflow,
        Mnemonic::Jno | Mnemonic::Cmovno | Mnemonic::Setno => !state.overflow,
        Mnemonic::Jp | Mnemonic::Cmovp | Mnemonic::Setp => state.parity,
        Mnemonic::Jnp | Mnemonic::Cmovnp | Mnemonic::Setnp => !state.parity,
        _ => return None,
    })
}

/// Execute a bounded x86-64 subset in a virtual CPU state.
///
/// Supported subset:
/// - 8/16/32/64-bit GPR MOV/ADD/ADC/SUB/SBB/CMP/AND/OR/XOR/TEST/INC/DEC/NEG/NOT/SHL/SHR/SAR/XCHG/XADD/CMPXCHG/BSWAP/BSF/BSR
/// - Bounded guest-memory GPR MOV from registers/immediates, arithmetic/logic/unary/shift/XCHG
/// - MOVZX/MOVSX/MOVSXD, one/two/three-operand MUL/IMUL, bounded DIV/IDIV, partial-width LEA and immediate PUSH
/// - SSE2 XMM MOVDQA (16-byte aligned) / MOVDQU (unaligned), MOVD/MOVQ scalar transfers, packed logic/integer arithmetic/compare/shuffle/shift operations, PMOVMSKB, PUNPCKL/H, plus single-precision ADD/SUB/MUL/DIV/SQRT/MIN/MAX (packed and scalar; MXCSR exception state is not modeled)
/// - CMOVcc (16/32/64-bit GPR destinations), SETcc (8-bit GPR/memory), NOP, JMP/Jcc,
///   JRCXZ, LOOP/LOOPE/LOOPNE
/// - CALL/RET, register/immediate/memory PUSH and register/memory POP, LEAVE using the bounded guest stack
///
/// Direct branches must remain inside code. Guest memory accesses must fit
/// wholly inside one mapped, budget-reserved virtual region. No host pointers
/// are dereferenced. `CpuState::prepare_windows_x64_call` supports only integer/pointer entry
/// arguments and a bounded guest stack. This remains a validation interpreter,
/// not a complete x86-64 CPU or Windows compatibility environment.
pub fn execute_x86_64(
    code: &[u8],
    mut state: CpuState,
    max_steps: usize,
) -> Result<CpuState, CpuError> {
    execute_x86_64_in_place(code, &mut state, max_steps)?;
    Ok(state)
}

/// Executes against a caller-owned state so Runtime can retain its mapped
/// guest address space after both successful and failed interpreter runs.
enum CodeSource<'a> {
    Slice(&'a [u8]),
    Mapped { base: u64, length: usize },
}

/// Executes against a caller-owned state using an independent code slice whose
/// offsets are also the guest RIP values. Retained for existing probes/tests.
pub fn execute_x86_64_in_place(
    code: &[u8],
    state: &mut CpuState,
    max_steps: usize,
) -> Result<(), CpuError> {
    execute_x86_64_inner(CodeSource::Slice(code), state, max_steps)
}

/// Executes code fetched from a mapped guest virtual-address range.
///
/// RIP and direct branch destinations are virtual addresses. Instruction bytes
/// are fetched from GuestAddressSpace, not from a host-side code slice.
pub fn execute_x86_64_mapped_in_place(
    code_base: u64,
    code_length: usize,
    state: &mut CpuState,
    max_steps: usize,
) -> Result<(), CpuError> {
    if code_length == 0 || !state.memory.contains(code_base, code_length) {
        return Err(CpuError::MemoryOutOfBounds {
            ip: code_base,
            address: code_base,
            size: code_length,
        });
    }
    state.memory.check_access(code_base, code_length, GuestMemoryAccess::Execute)
        .map_err(|error| map_guest_memory_error(code_base, code_base, code_length, error))?;
    state.rip = code_base;
    execute_x86_64_inner(
        CodeSource::Mapped { base: code_base, length: code_length },
        state,
        max_steps,
    )
}

/// Executes mapped code while allowing a caller-supplied HLE dispatcher to
/// intercept calls to registered guest shim addresses.
pub fn execute_x86_64_mapped_in_place_with_handler(
    code_base: u64,
    code_length: usize,
    state: &mut CpuState,
    max_steps: usize,
    handler: &mut dyn GuestCallHandler,
) -> Result<(), CpuError> {
    if code_length == 0 || !state.memory.contains(code_base, code_length) {
        return Err(CpuError::MemoryOutOfBounds {
            ip: code_base,
            address: code_base,
            size: code_length,
        });
    }
    state.memory.check_access(code_base, code_length, GuestMemoryAccess::Execute)
        .map_err(|error| map_guest_memory_error(code_base, code_base, code_length, error))?;
    state.rip = code_base;
    execute_x86_64_inner_with_handler(
        CodeSource::Mapped { base: code_base, length: code_length },
        state,
        max_steps,
        Some(handler),
    )
}

/// Intercepts a registered HLE shim address before the CPU tries to decode it
/// as guest machine code. A handled call must complete its guest return frame.
pub trait GuestCallHandler {
    fn handle_guest_call(&mut self, target: u64, state: &mut CpuState) -> Result<bool, CpuError>;
}

fn execute_x86_64_inner(
    code_source: CodeSource<'_>,
    state: &mut CpuState,
    max_steps: usize,
) -> Result<(), CpuError> {
    execute_x86_64_inner_with_handler(code_source, state, max_steps, None)
}

fn execute_x86_64_inner_with_handler(
    code_source: CodeSource<'_>,
    mut state: &mut CpuState,
    max_steps: usize,
    mut handler: Option<&mut dyn GuestCallHandler>,
) -> Result<(), CpuError> {
    let (code_base, code_length) = match &code_source {
        CodeSource::Slice(code) => (0, code.len()),
        CodeSource::Mapped { base, length } => (*base, *length),
    };
    let code_end = code_base.checked_add(code_length as u64)
        .ok_or(CpuError::InvalidBranchTarget { ip: code_base, target: u64::MAX })?;

    for _ in 0..max_steps {
        let ip = state.rip;
        if let Some(call_handler) = handler.as_deref_mut() {
            if call_handler.handle_guest_call(ip, state)? {
                continue;
            }
        }
        let mut fetched = [0_u8; 15];
        let bytes: &[u8] = match &code_source {
            CodeSource::Slice(code) => {
                let offset = usize::try_from(ip).map_err(|_| CpuError::MissingReturn)?;
                let remaining = code.get(offset..).ok_or(CpuError::MissingReturn)?;
                let count = remaining.len().min(fetched.len());
                &remaining[..count]
            }
            CodeSource::Mapped { base, length } => {
                let offset = usize::try_from(ip.checked_sub(*base).ok_or(CpuError::MissingReturn)?)
                    .map_err(|_| CpuError::MissingReturn)?;
                if offset >= *length {
                    return Err(CpuError::MissingReturn);
                }
                let count = (*length - offset).min(fetched.len());
                fetch_guest_memory(state, ip, ip, &mut fetched[..count])?;
                &fetched[..count]
            }
        };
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
            Mnemonic::Addps
            | Mnemonic::Subps
            | Mnemonic::Mulps
            | Mnemonic::Divps
            | Mnemonic::Sqrtps
            | Mnemonic::Minps
            | Mnemonic::Maxps
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let source = read_xmm_operand(&state, &instruction, ip)?;
                let destination = state.xmm[dst];
                for lane in 0..4 {
                    let start = lane * 4;
                    let lhs = f32::from_bits(u32::from_le_bytes(
                        destination[start..start + 4]
                            .try_into()
                            .expect("fixed packed f32 lane"),
                    ));
                    let rhs = f32::from_bits(u32::from_le_bytes(
                        source[start..start + 4]
                            .try_into()
                            .expect("fixed packed f32 lane"),
                    ));
                    let result = apply_f32_operation(mnemonic, lhs, rhs).to_bits();
                    state.xmm[dst][start..start + 4]
                        .copy_from_slice(&result.to_le_bytes());
                }
                state.rip = next_ip;
            }
            Mnemonic::Addss
            | Mnemonic::Subss
            | Mnemonic::Mulss
            | Mnemonic::Divss
            | Mnemonic::Sqrtss
            | Mnemonic::Minss
            | Mnemonic::Maxss
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let source_bits = read_scalar_f32_source(&state, &instruction, ip)?;
                let destination_bits = u32::from_le_bytes(
                    state.xmm[dst][..4]
                        .try_into()
                        .expect("fixed scalar destination lane"),
                );
                let lhs = f32::from_bits(destination_bits);
                let rhs = f32::from_bits(source_bits);
                let result = apply_f32_operation(mnemonic, lhs, rhs).to_bits();
                state.xmm[dst][..4].copy_from_slice(&result.to_le_bytes());
                // Scalar SSE operations preserve the upper 96 destination bits.
                state.rip = next_ip;
            }
            Mnemonic::Movd | Mnemonic::Movq
                if instruction.op0_kind() == OpKind::Register
                    && xmm_index(instruction.op0_register()).is_some() =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let width = if mnemonic == Mnemonic::Movd { 32_u8 } else { 64_u8 };
                let size = usize::from(width / 8);
                let value = match instruction.op_kind(1) {
                    OpKind::Register => {
                        let source_register = instruction.op_register(1);
                        if let Some(source_xmm) = xmm_index(source_register) {
                            if mnemonic != Mnemonic::Movq {
                                return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                            }
                            u64::from_le_bytes(
                                state.xmm[source_xmm][..8]
                                    .try_into()
                                    .expect("fixed qword XMM source"),
                            )
                        } else {
                            let Some(source_slice) = gpr_slice(source_register) else {
                                return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                            };
                            if source_slice.width != width {
                                return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                            }
                            read_gpr_register(&state, source_register)
                                .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?
                        }
                    }
                    OpKind::Memory => {
                        if instruction.memory_size().size() != size {
                            return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                        }
                        let address = memory_address(&state, &instruction, ip)?;
                        load_gpr_memory(&state, ip, address, size)?
                    }
                    _ => return Err(CpuError::UnsupportedInstruction { ip, mnemonic }),
                };
                state.xmm[dst] = [0; 16];
                state.xmm[dst][..size].copy_from_slice(&value.to_le_bytes()[..size]);
                state.rip = next_ip;
            }
            Mnemonic::Movd | Mnemonic::Movq
                if matches!(instruction.op1_kind(), OpKind::Register)
                    && xmm_index(instruction.op1_register()).is_some() =>
            {
                let Some(src) = xmm_index(instruction.op1_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let width = if mnemonic == Mnemonic::Movd { 32_u8 } else { 64_u8 };
                let size = usize::from(width / 8);
                let mut bytes = [0_u8; 8];
                bytes[..size].copy_from_slice(&state.xmm[src][..size]);
                let value = u64::from_le_bytes(bytes);
                match instruction.op_kind(0) {
                    OpKind::Register => {
                        let destination = instruction.op_register(0);
                        let Some(destination_slice) = gpr_slice(destination) else {
                            return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                        };
                        if destination_slice.width != width {
                            return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                        }
                        write_gpr_register(&mut state, destination, value);
                    }
                    OpKind::Memory => {
                        if instruction.memory_size().size() != size {
                            return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                        }
                        let address = memory_address(&state, &instruction, ip)?;
                        store_gpr_memory(&mut state, ip, address, size, value)?;
                    }
                    _ => return Err(CpuError::UnsupportedInstruction { ip, mnemonic }),
                }
                state.rip = next_ip;
            }
            Mnemonic::Movdqa
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Register =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(src) = xmm_index(instruction.op1_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                state.xmm[dst] = state.xmm[src];
                state.rip = next_ip;
            }
            Mnemonic::Movdqa
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Memory =>
            {
                if instruction.memory_size().size() != 16 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let address = aligned_memory_address(&state, &instruction, ip, 16)?;
                state.xmm[dst] = load_xmm_memory(&state, ip, address)?;
                state.rip = next_ip;
            }
            Mnemonic::Movdqa
                if instruction.op0_kind() == OpKind::Memory
                    && instruction.op1_kind() == OpKind::Register =>
            {
                if instruction.memory_size().size() != 16 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let Some(src) = xmm_index(instruction.op1_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let address = aligned_memory_address(&state, &instruction, ip, 16)?;
                let value = state.xmm[src];
                store_xmm_memory(&mut state, ip, address, &value)?;
                state.rip = next_ip;
            }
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
            Mnemonic::Psrlw
            | Mnemonic::Psrld
            | Mnemonic::Psrlq
            | Mnemonic::Psraw
            | Mnemonic::Psrad
            | Mnemonic::Psllw
            | Mnemonic::Pslld
            | Mnemonic::Psllq
            | Mnemonic::Psrldq
            | Mnemonic::Pslldq
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Immediate8 =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let count = usize::from(instruction.immediate8());
                if matches!(mnemonic, Mnemonic::Psrldq | Mnemonic::Pslldq) {
                    let source = state.xmm[dst];
                    let mut shifted = [0_u8; 16];
                    if count < 16 {
                        for index in 0..16 {
                            let source_index = if mnemonic == Mnemonic::Psrldq {
                                index + count
                            } else {
                                index.checked_sub(count).unwrap_or(16)
                            };
                            if source_index < 16 {
                                shifted[index] = source[source_index];
                            }
                        }
                    }
                    state.xmm[dst] = shifted;
                } else {
                    let lane_width: usize = match mnemonic {
                        Mnemonic::Psrlw | Mnemonic::Psraw | Mnemonic::Psllw => 2,
                        Mnemonic::Psrld | Mnemonic::Psrad | Mnemonic::Pslld => 4,
                        Mnemonic::Psrlq | Mnemonic::Psllq => 8,
                        _ => unreachable!(),
                    };
                    let lane_bits = (lane_width * 8) as u32;
                    let mask = if lane_bits == 64 {
                        u64::MAX
                    } else {
                        (1_u64 << lane_bits) - 1
                    };
                    for start in (0..16).step_by(lane_width) {
                        let mut lane_bytes = [0_u8; 8];
                        lane_bytes[..lane_width]
                            .copy_from_slice(&state.xmm[dst][start..start + lane_width]);
                        let value = u64::from_le_bytes(lane_bytes) & mask;
                        let result = match mnemonic {
                            Mnemonic::Psrlw | Mnemonic::Psrld | Mnemonic::Psrlq => {
                                if count >= lane_bits as usize { 0 } else { value >> count }
                            }
                            Mnemonic::Psllw | Mnemonic::Pslld | Mnemonic::Psllq => {
                                if count >= lane_bits as usize {
                                    0
                                } else {
                                    value.wrapping_shl(count as u32) & mask
                                }
                            }
                            Mnemonic::Psraw | Mnemonic::Psrad => {
                                let sign = (value & (1_u64 << (lane_bits - 1))) != 0;
                                if count >= lane_bits as usize {
                                    if sign { mask } else { 0 }
                                } else {
                                    ((sign_extend(value, lane_bits as u8) as i64) >> count) as u64
                                        & mask
                                }
                            }
                            _ => unreachable!(),
                        };
                        state.xmm[dst][start..start + lane_width]
                            .copy_from_slice(&result.to_le_bytes()[..lane_width]);
                    }
                }
                state.rip = next_ip;
            }
            Mnemonic::Pinsrw
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op2_kind() == OpKind::Immediate8 =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let (value, source_width) = read_gpr_source(&state, &instruction, 1, ip)?;
                let valid_source = match instruction.op_kind(1) {
                    OpKind::Register => source_width == 32,
                    OpKind::Memory => source_width == 16,
                    _ => false,
                };
                if !valid_source {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let lane = usize::from(instruction.immediate8() & 0x07);
                let start = lane * 2;
                state.xmm[dst][start..start + 2]
                    .copy_from_slice(&(value as u16).to_le_bytes());
                state.rip = next_ip;
            }
            Mnemonic::Pextrw
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Register
                    && instruction.op2_kind() == OpKind::Immediate8 =>
            {
                let destination = instruction.op0_register();
                let Some(dst) = gpr_slice(destination) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(src) = xmm_index(instruction.op1_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if dst.width != 32 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let lane = usize::from(instruction.immediate8() & 0x07);
                let start = lane * 2;
                let value = u16::from_le_bytes(
                    state.xmm[src][start..start + 2]
                        .try_into()
                        .expect("fixed XMM word lane"),
                );
                write_gpr_register(&mut state, destination, u64::from(value));
                state.rip = next_ip;
            }
            Mnemonic::Pshuflw | Mnemonic::Pshufhw
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op2_kind() == OpKind::Immediate8 =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let source = read_xmm_operand(&state, &instruction, ip)?;
                let control = instruction.immediate8();
                let mut shuffled = source;
                let half_start = if mnemonic == Mnemonic::Pshufhw { 8 } else { 0 };
                for destination_lane in 0..4 {
                    let source_lane = usize::from((control >> (destination_lane * 2)) & 0x03);
                    let source_start = half_start + source_lane * 2;
                    let destination_start = half_start + destination_lane * 2;
                    shuffled[destination_start..destination_start + 2]
                        .copy_from_slice(&source[source_start..source_start + 2]);
                }
                state.xmm[dst] = shuffled;
                state.rip = next_ip;
            }
            Mnemonic::Pshufd
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op2_kind() == OpKind::Immediate8 =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let source = read_xmm_operand(&state, &instruction, ip)?;
                let control = instruction.immediate8();
                let mut shuffled = [0_u8; 16];
                for destination_lane in 0..4 {
                    let source_lane = usize::from((control >> (destination_lane * 2)) & 0x03);
                    let source_start = source_lane * 4;
                    let destination_start = destination_lane * 4;
                    shuffled[destination_start..destination_start + 4]
                        .copy_from_slice(&source[source_start..source_start + 4]);
                }
                state.xmm[dst] = shuffled;
                state.rip = next_ip;
            }
            Mnemonic::Punpcklbw
            | Mnemonic::Punpcklwd
            | Mnemonic::Punpckldq
            | Mnemonic::Punpcklqdq
            | Mnemonic::Punpckhbw
            | Mnemonic::Punpckhwd
            | Mnemonic::Punpckhdq
            | Mnemonic::Punpckhqdq
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let rhs = read_xmm_operand(&state, &instruction, ip)?;
                let (lane_width, high_half) = match mnemonic {
                    Mnemonic::Punpcklbw => (1_usize, false),
                    Mnemonic::Punpcklwd => (2, false),
                    Mnemonic::Punpckldq => (4, false),
                    Mnemonic::Punpcklqdq => (8, false),
                    Mnemonic::Punpckhbw => (1, true),
                    Mnemonic::Punpckhwd => (2, true),
                    Mnemonic::Punpckhdq => (4, true),
                    Mnemonic::Punpckhqdq => (8, true),
                    _ => unreachable!(),
                };
                let source_half_start = if high_half { 8 } else { 0 };
                let old_lhs = state.xmm[dst];
                for lane in 0..(8 / lane_width) {
                    let source_offset = source_half_start + lane * lane_width;
                    let output_offset = lane * lane_width * 2;
                    state.xmm[dst][output_offset..output_offset + lane_width]
                        .copy_from_slice(&old_lhs[source_offset..source_offset + lane_width]);
                    state.xmm[dst][output_offset + lane_width..output_offset + lane_width * 2]
                        .copy_from_slice(&rhs[source_offset..source_offset + lane_width]);
                }
                state.rip = next_ip;
            }
            Mnemonic::Pcmpeqb | Mnemonic::Pcmpeqw | Mnemonic::Pcmpeqd
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let rhs = read_xmm_operand(&state, &instruction, ip)?;
                let lane_width: usize = match mnemonic {
                    Mnemonic::Pcmpeqb => 1,
                    Mnemonic::Pcmpeqw => 2,
                    Mnemonic::Pcmpeqd => 4,
                    _ => unreachable!(),
                };
                for start in (0..16).step_by(lane_width) {
                    let equal = state.xmm[dst][start..start + lane_width]
                        == rhs[start..start + lane_width];
                    state.xmm[dst][start..start + lane_width]
                        .fill(if equal { 0xFF } else { 0x00 });
                }
                state.rip = next_ip;
            }
            Mnemonic::Pmovmskb
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Register =>
            {
                let destination = instruction.op0_register();
                let Some(dst) = gpr_slice(destination) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(src) = xmm_index(instruction.op1_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if dst.width != 32 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let mut mask = 0_u32;
                for byte_index in 0..16 {
                    if (state.xmm[src][byte_index] & 0x80) != 0 {
                        mask |= 1_u32 << byte_index;
                    }
                }
                write_gpr_register(&mut state, destination, u64::from(mask));
                state.rip = next_ip;
            }
            Mnemonic::Pxor | Mnemonic::Pand | Mnemonic::Pandn | Mnemonic::Por
            | Mnemonic::Paddb | Mnemonic::Paddw | Mnemonic::Paddd | Mnemonic::Paddq
            | Mnemonic::Psubb | Mnemonic::Psubw | Mnemonic::Psubd | Mnemonic::Psubq
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = xmm_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let rhs = read_xmm_operand(&state, &instruction, ip)?;
                match mnemonic {
                    Mnemonic::Pxor | Mnemonic::Pand | Mnemonic::Pandn | Mnemonic::Por => {
                        for (lhs_byte, rhs_byte) in state.xmm[dst].iter_mut().zip(rhs) {
                            *lhs_byte = match mnemonic {
                                Mnemonic::Pxor => *lhs_byte ^ rhs_byte,
                                Mnemonic::Pand => *lhs_byte & rhs_byte,
                                Mnemonic::Pandn => !*lhs_byte & rhs_byte,
                                Mnemonic::Por => *lhs_byte | rhs_byte,
                                _ => unreachable!(),
                            };
                        }
                    }
                    _ => {
                        let lane_width: usize = match mnemonic {
                            Mnemonic::Paddb | Mnemonic::Psubb => 1,
                            Mnemonic::Paddw | Mnemonic::Psubw => 2,
                            Mnemonic::Paddd | Mnemonic::Psubd => 4,
                            Mnemonic::Paddq | Mnemonic::Psubq => 8,
                            _ => unreachable!(),
                        };
                        let lane_bits = (lane_width * 8) as u32;
                        let mask = if lane_bits == 64 {
                            u64::MAX
                        } else {
                            (1_u64 << lane_bits) - 1
                        };
                        for start in (0..16).step_by(lane_width) {
                            let mut lhs_bytes = [0_u8; 8];
                            let mut rhs_bytes = [0_u8; 8];
                            lhs_bytes[..lane_width]
                                .copy_from_slice(&state.xmm[dst][start..start + lane_width]);
                            rhs_bytes[..lane_width]
                                .copy_from_slice(&rhs[start..start + lane_width]);
                            let lhs = u64::from_le_bytes(lhs_bytes);
                            let rhs = u64::from_le_bytes(rhs_bytes);
                            let is_add = matches!(
                                mnemonic,
                                Mnemonic::Paddb | Mnemonic::Paddw | Mnemonic::Paddd | Mnemonic::Paddq
                            );
                            let result = if is_add {
                                lhs.wrapping_add(rhs) & mask
                            } else {
                                lhs.wrapping_sub(rhs) & mask
                            };
                            state.xmm[dst][start..start + lane_width]
                                .copy_from_slice(&result.to_le_bytes()[..lane_width]);
                        }
                    }
                }
                state.rip = next_ip;
            }
            Mnemonic::Lea
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Memory =>
            {
                let Some(_dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let address = memory_address(&state, &instruction, ip)?;
                write_gpr_register(&mut state, instruction.op0_register(), address);
                state.rip = next_ip;
            }
            Mnemonic::Movzx | Mnemonic::Movsx | Mnemonic::Movsxd
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let (source, source_width) =
                    read_gpr_source(&state, &instruction, 1, ip)?;
                let valid_width = match mnemonic {
                    Mnemonic::Movsxd => source_width == 32 && dst.width == 64,
                    Mnemonic::Movzx | Mnemonic::Movsx => {
                        matches!(source_width, 8 | 16) && source_width < dst.width
                    }
                    _ => false,
                };
                if !valid_width {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let value = if matches!(mnemonic, Mnemonic::Movsx | Mnemonic::Movsxd) {
                    sign_extend(source, source_width)
                } else {
                    source & width_mask(source_width)
                };
                write_gpr_register(&mut state, instruction.op0_register(), value);
                state.rip = next_ip;
            }
            Mnemonic::Mov
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Memory =>
            {
                let Some(dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let size = instruction.memory_size().size() as usize;
                if !matches!(size, 1 | 2 | 4 | 8) || size * 8 != usize::from(dst.width) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let address = memory_address(&state, &instruction, ip)?;
                let value = load_gpr_memory(&state, ip, address, size)?;
                write_gpr_register(&mut state, instruction.op0_register(), value);
                state.rip = next_ip;
            }
            Mnemonic::Mov
                if instruction.op0_kind() == OpKind::Memory
                    && instruction.op1_kind() != OpKind::Register =>
            {
                let size = instruction.memory_size().size() as usize;
                if !matches!(size, 1 | 2 | 4 | 8) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let width = (size * 8) as u8;
                let value = read_gpr_operand(&state, &instruction, 1, width)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let address = memory_address(&state, &instruction, ip)?;
                store_gpr_memory(&mut state, ip, address, size, value)?;
                state.rip = next_ip;
            }
            Mnemonic::Mov
                if instruction.op0_kind() == OpKind::Memory
                    && instruction.op1_kind() == OpKind::Register =>
            {
                let Some(src) = gpr_slice(instruction.op1_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let size = instruction.memory_size().size() as usize;
                if !matches!(size, 1 | 2 | 4 | 8) || size * 8 != usize::from(src.width) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let address = memory_address(&state, &instruction, ip)?;
                let value = read_gpr_register(&state, instruction.op1_register())
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                store_gpr_memory(&mut state, ip, address, size, value)?;
                state.rip = next_ip;
            }
            Mnemonic::Mov if instruction.op0_kind() == OpKind::Register => {
                let Some(dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(value) = read_gpr_operand(&state, &instruction, 1, dst.width) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                write_gpr_register(&mut state, instruction.op0_register(), value);
                state.rip = next_ip;
            }
            Mnemonic::Shl | Mnemonic::Shr | Mnemonic::Sar
                if instruction.op0_kind() == OpKind::Memory =>
            {
                let size = instruction.memory_size().size() as usize;
                if !matches!(size, 1 | 2 | 4 | 8) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let width = (size * 8) as u8;
                let count = read_shift_count(&state, &instruction, ip)?;
                let address = memory_address(&state, &instruction, ip)?;
                let lhs = load_gpr_memory(&state, ip, address, size)?;
                let result = shift_gpr_result(&mut state, mnemonic, lhs, width, count, ip)?;
                store_gpr_memory(&mut state, ip, address, size, result)?;
                state.rip = next_ip;
            }
            Mnemonic::Xchg
                if instruction.op0_kind() == OpKind::Memory
                    && instruction.op1_kind() == OpKind::Register =>
            {
                let Some(src) = gpr_slice(instruction.op1_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let size = instruction.memory_size().size() as usize;
                if !matches!(size, 1 | 2 | 4 | 8) || size * 8 != usize::from(src.width) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let address = memory_address(&state, &instruction, ip)?;
                let memory_value = load_gpr_memory(&state, ip, address, size)?;
                let register_value = read_gpr_register(&state, instruction.op1_register())
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                store_gpr_memory(&mut state, ip, address, size, register_value)?;
                write_gpr_register(&mut state, instruction.op1_register(), memory_value);
                state.rip = next_ip;
            }
            Mnemonic::Inc | Mnemonic::Dec | Mnemonic::Neg | Mnemonic::Not
                if instruction.op0_kind() == OpKind::Memory =>
            {
                let size = instruction.memory_size().size() as usize;
                if !matches!(size, 1 | 2 | 4 | 8) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let width = (size * 8) as u8;
                let address = memory_address(&state, &instruction, ip)?;
                let lhs = load_gpr_memory(&state, ip, address, size)?;
                let result = unary_gpr_result(&mut state, mnemonic, lhs, width)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                store_gpr_memory(&mut state, ip, address, size, result)?;
                state.rip = next_ip;
            }
            Mnemonic::Cmpxchg
                if instruction.op0_kind() == OpKind::Memory
                    && instruction.op1_kind() == OpKind::Register =>
            {
                let size = instruction.memory_size().size() as usize;
                if !matches!(size, 1 | 2 | 4 | 8) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let width = (size * 8) as u8;
                let source_register = instruction.op1_register();
                let Some(source_slice) = gpr_slice(source_register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if source_slice.width != width {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let accumulator = accumulator_register(width)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let accumulator_value = read_gpr_register(&state, accumulator)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let source_value = read_gpr_register(&state, source_register)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let address = memory_address(&state, &instruction, ip)?;
                let destination_value = load_gpr_memory(&state, ip, address, size)?;
                let result = accumulator_value.wrapping_sub(destination_value)
                    & width_mask(width);
                set_sub_flags_width(
                    &mut state,
                    accumulator_value,
                    destination_value,
                    result,
                    width,
                );
                if accumulator_value == destination_value {
                    store_gpr_memory(&mut state, ip, address, size, source_value)?;
                } else {
                    write_gpr_register(&mut state, accumulator, destination_value);
                }
                state.rip = next_ip;
            }
            Mnemonic::Xadd
                if instruction.op0_kind() == OpKind::Memory
                    && instruction.op1_kind() == OpKind::Register =>
            {
                let size = instruction.memory_size().size() as usize;
                if !matches!(size, 1 | 2 | 4 | 8) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let width = (size * 8) as u8;
                let source_register = instruction.op1_register();
                let Some(source_slice) = gpr_slice(source_register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if source_slice.width != width {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let address = memory_address(&state, &instruction, ip)?;
                let destination_old = load_gpr_memory(&state, ip, address, size)?;
                let source_old = read_gpr_register(&state, source_register)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let result = destination_old.wrapping_add(source_old) & width_mask(width);
                set_add_flags_width(&mut state, destination_old, source_old, result, width);
                store_gpr_memory(&mut state, ip, address, size, result)?;
                write_gpr_register(&mut state, source_register, destination_old);
                state.rip = next_ip;
            }
            Mnemonic::Add
            | Mnemonic::Adc
            | Mnemonic::Sub
            | Mnemonic::Sbb
            | Mnemonic::Cmp
            | Mnemonic::And
            | Mnemonic::Or
            | Mnemonic::Xor
            | Mnemonic::Test
                if instruction.op0_kind() == OpKind::Memory =>
            {
                let size = instruction.memory_size().size() as usize;
                if !matches!(size, 1 | 2 | 4 | 8) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let width = (size * 8) as u8;
                let address = memory_address(&state, &instruction, ip)?;
                let lhs = load_gpr_memory(&state, ip, address, size)?;
                let Some(rhs) = read_gpr_operand(&state, &instruction, 1, width) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let mask = width_mask(width);
                let result = match mnemonic {
                    Mnemonic::Add => {
                        let result = lhs.wrapping_add(rhs) & mask;
                        set_add_flags_width(&mut state, lhs, rhs, result, width);
                        result
                    }
                    Mnemonic::Adc => {
                        let carry_in = state.carry;
                        let result = (u128::from(lhs) + u128::from(rhs) + carry_in as u128) as u64 & mask;
                        set_adc_flags_width(&mut state, lhs, rhs, carry_in, result, width);
                        result
                    }
                    Mnemonic::Sbb => {
                        let borrow_in = state.carry;
                        let result = lhs.wrapping_sub(rhs).wrapping_sub(borrow_in as u64) & mask;
                        set_sbb_flags_width(&mut state, lhs, rhs, borrow_in, result, width);
                        result
                    }
                    Mnemonic::Sub | Mnemonic::Cmp => {
                        let result = lhs.wrapping_sub(rhs) & mask;
                        set_sub_flags_width(&mut state, lhs, rhs, result, width);
                        result
                    }
                    Mnemonic::And | Mnemonic::Test => {
                        let result = lhs & rhs;
                        set_logic_flags_width(&mut state, result, width);
                        result
                    }
                    Mnemonic::Or => {
                        let result = lhs | rhs;
                        set_logic_flags_width(&mut state, result, width);
                        result
                    }
                    Mnemonic::Xor => {
                        let result = lhs ^ rhs;
                        set_logic_flags_width(&mut state, result, width);
                        result
                    }
                    _ => unreachable!(),
                } & mask;
                if !matches!(mnemonic, Mnemonic::Cmp | Mnemonic::Test) {
                    store_gpr_memory(&mut state, ip, address, size, result)?;
                }
                state.rip = next_ip;
            }
            Mnemonic::Shl | Mnemonic::Shr | Mnemonic::Sar
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let count = read_shift_count(&state, &instruction, ip)?;
                let lhs = read_gpr_register(&state, instruction.op0_register())
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let result =
                    shift_gpr_result(&mut state, mnemonic, lhs, dst.width, count, ip)?;
                write_gpr_register(&mut state, instruction.op0_register(), result);
                state.rip = next_ip;
            }
            Mnemonic::Xchg
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Register =>
            {
                let left_register = instruction.op0_register();
                let right_register = instruction.op1_register();
                let Some(left_slice) = gpr_slice(left_register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(right_slice) = gpr_slice(right_register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if left_slice.width != right_slice.width {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let left_value = read_gpr_register(&state, left_register)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let right_value = read_gpr_register(&state, right_register)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                write_gpr_register(&mut state, left_register, right_value);
                write_gpr_register(&mut state, right_register, left_value);
                state.rip = next_ip;
            }
            Mnemonic::Inc | Mnemonic::Dec | Mnemonic::Neg | Mnemonic::Not
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let lhs = read_gpr_register(&state, instruction.op0_register())
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let result = unary_gpr_result(&mut state, mnemonic, lhs, dst.width)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                write_gpr_register(&mut state, instruction.op0_register(), result);
                state.rip = next_ip;
            }
            Mnemonic::And | Mnemonic::Or | Mnemonic::Xor | Mnemonic::Test
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(lhs) = read_gpr_register(&state, instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(rhs) = read_gpr_operand(&state, &instruction, 1, dst.width) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let result = match mnemonic {
                    Mnemonic::And | Mnemonic::Test => lhs & rhs,
                    Mnemonic::Or => lhs | rhs,
                    Mnemonic::Xor => lhs ^ rhs,
                    _ => unreachable!(),
                } & dst.mask();
                set_logic_flags_width(&mut state, result, dst.width);
                if mnemonic != Mnemonic::Test {
                    write_gpr_register(&mut state, instruction.op0_register(), result);
                }
                state.rip = next_ip;
            }
            Mnemonic::Bswap if instruction.op0_kind() == OpKind::Register => {
                let register = instruction.op0_register();
                let Some(dst) = gpr_slice(register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if !matches!(dst.width, 32 | 64) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let value = read_gpr_register(&state, register)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let result = if dst.width == 32 {
                    u64::from((value as u32).swap_bytes())
                } else {
                    value.swap_bytes()
                };
                write_gpr_register(&mut state, register, result);
                state.rip = next_ip;
            }
            Mnemonic::Bsf | Mnemonic::Bsr
                if instruction.op0_kind() == OpKind::Register =>
            {
                let register = instruction.op0_register();
                let Some(dst) = gpr_slice(register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if !matches!(dst.width, 16 | 32 | 64) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let (source, source_width) = read_gpr_source(&state, &instruction, 1, ip)?;
                if source_width != dst.width {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let source = source & width_mask(dst.width);
                if source == 0 {
                    state.zero = true;
                    // The destination is undefined for a zero source; keep
                    // it unchanged instead of inventing an index.
                } else {
                    let index = if mnemonic == Mnemonic::Bsf {
                        source.trailing_zeros()
                    } else {
                        63 - source.leading_zeros()
                    };
                    write_gpr_register(&mut state, register, u64::from(index));
                    state.zero = false;
                }
                // CF/PF/AF/SF/OF are undefined for BSF/BSR, so retain their
                // tracked values in this deliberately bounded interpreter.
                state.rip = next_ip;
            }
            Mnemonic::Cmova
            | Mnemonic::Cmovae
            | Mnemonic::Cmovb
            | Mnemonic::Cmovbe
            | Mnemonic::Cmove
            | Mnemonic::Cmovg
            | Mnemonic::Cmovge
            | Mnemonic::Cmovl
            | Mnemonic::Cmovle
            | Mnemonic::Cmovne
            | Mnemonic::Cmovno
            | Mnemonic::Cmovnp
            | Mnemonic::Cmovns
            | Mnemonic::Cmovo
            | Mnemonic::Cmovp
            | Mnemonic::Cmovs
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if !matches!(dst.width, 16 | 32 | 64) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let (source, source_width) = read_gpr_source(&state, &instruction, 1, ip)?;
                if source_width != dst.width {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                if condition(&state, mnemonic).ok_or(CpuError::UnsupportedInstruction {
                    ip,
                    mnemonic,
                })? {
                    write_gpr_register(&mut state, instruction.op0_register(), source);
                }
                state.rip = next_ip;
            }
            Mnemonic::Seta
            | Mnemonic::Setae
            | Mnemonic::Setb
            | Mnemonic::Setbe
            | Mnemonic::Sete
            | Mnemonic::Setg
            | Mnemonic::Setge
            | Mnemonic::Setl
            | Mnemonic::Setle
            | Mnemonic::Setne
            | Mnemonic::Setno
            | Mnemonic::Setnp
            | Mnemonic::Setns
            | Mnemonic::Seto
            | Mnemonic::Setp
            | Mnemonic::Sets => {
                let value = if condition(&state, mnemonic).ok_or(
                    CpuError::UnsupportedInstruction { ip, mnemonic },
                )? { 1_u64 } else { 0_u64 };
                match instruction.op0_kind() {
                    OpKind::Register => {
                        let register = instruction.op0_register();
                        let Some(dst) = gpr_slice(register) else {
                            return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                        };
                        if dst.width != 8 {
                            return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                        }
                        write_gpr_register(&mut state, register, value);
                    }
                    OpKind::Memory => {
                        if instruction.memory_size().size() != 1 {
                            return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                        }
                        let address = memory_address(&state, &instruction, ip)?;
                        store_gpr_memory(&mut state, ip, address, 1, value)?;
                    }
                    _ => return Err(CpuError::UnsupportedInstruction { ip, mnemonic }),
                }
                state.rip = next_ip;
            }
            Mnemonic::Div | Mnemonic::Idiv
                if matches!(instruction.op0_kind(), OpKind::Register | OpKind::Memory) =>
            {
                let (divisor, width) = read_gpr_source(&state, &instruction, 0, ip)?;
                if !matches!(width, 8 | 16 | 32 | 64) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                divide_gpr_pair(&mut state, divisor, width, mnemonic == Mnemonic::Idiv, ip)?;
                state.rip = next_ip;
            }
            Mnemonic::Mul | Mnemonic::Imul
                if instruction.op_count() == 1
                    && matches!(instruction.op0_kind(), OpKind::Register | OpKind::Memory) =>
            {
                let (source, width) = read_gpr_source(&state, &instruction, 0, ip)?;
                if !matches!(width, 8 | 16 | 32 | 64) {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let accumulator = accumulator_register(width)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let (_, high_register) = division_register_pair(width)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let accumulator_value = read_gpr_register(&state, accumulator)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let mask = width_mask(width);
                let (low_result, high_result, overflow) = if mnemonic == Mnemonic::Mul {
                    let product =
                        u128::from(accumulator_value & mask) * u128::from(source & mask);
                    let low = (product & u128::from(mask)) as u64;
                    let high = ((product >> width) & u128::from(mask)) as u64;
                    (low, high, high != 0)
                } else {
                    let lhs_signed = sign_extend(accumulator_value, width) as i64 as i128;
                    let rhs_signed = sign_extend(source, width) as i64 as i128;
                    let product = lhs_signed * rhs_signed;
                    let bits = product as u128;
                    let low = (bits & u128::from(mask)) as u64;
                    let high = ((bits >> width) & u128::from(mask)) as u64;
                    let min = -(1_i128 << (width - 1));
                    let max = (1_i128 << (width - 1)) - 1;
                    (low, high, product < min || product > max)
                };
                write_gpr_register(&mut state, accumulator, low_result);
                write_gpr_register(&mut state, high_register, high_result);
                state.carry = overflow;
                state.overflow = overflow;
                // Other arithmetic flags are undefined for MUL/IMUL and
                // remain unchanged in this bounded interpreter.
                state.rip = next_ip;
            }
            Mnemonic::Imul
                if instruction.op0_kind() == OpKind::Register
                    && matches!(instruction.op_count(), 2 | 3) =>
            {
                let Some(dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let lhs = if instruction.op_count() == 2 {
                    read_gpr_register(&state, instruction.op0_register())
                        .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?
                } else {
                    let (value, source_width) =
                        read_gpr_source(&state, &instruction, 1, ip)?;
                    if source_width != dst.width {
                        return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                    }
                    value
                };
                let rhs = if instruction.op_count() == 2 {
                    let (value, source_width) =
                        read_gpr_source(&state, &instruction, 1, ip)?;
                    if source_width != dst.width {
                        return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                    }
                    value
                } else {
                    read_gpr_operand(&state, &instruction, 2, dst.width)
                        .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?
                };
                let lhs_signed = sign_extend(lhs, dst.width) as i64 as i128;
                let rhs_signed = sign_extend(rhs, dst.width) as i64 as i128;
                let product = lhs_signed * rhs_signed;
                let result = (product as u128 as u64) & dst.mask();
                let truncated_signed = sign_extend(result, dst.width) as i64 as i128;
                let overflow = product != truncated_signed;
                state.carry = overflow;
                state.overflow = overflow;
                // SF/ZF/PF are undefined for IMUL and intentionally left
                // unchanged instead of manufacturing architectural values.
                write_gpr_register(&mut state, instruction.op0_register(), result);
                state.rip = next_ip;
            }
            Mnemonic::Cmpxchg
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Register =>
            {
                let destination_register = instruction.op0_register();
                let source_register = instruction.op1_register();
                let Some(destination_slice) = gpr_slice(destination_register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(source_slice) = gpr_slice(source_register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if destination_slice.width != source_slice.width {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let accumulator = accumulator_register(destination_slice.width)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let accumulator_value = read_gpr_register(&state, accumulator)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let destination_value = read_gpr_register(&state, destination_register)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let source_value = read_gpr_register(&state, source_register)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let result = accumulator_value.wrapping_sub(destination_value)
                    & destination_slice.mask();
                set_sub_flags_width(
                    &mut state,
                    accumulator_value,
                    destination_value,
                    result,
                    destination_slice.width,
                );
                if accumulator_value == destination_value {
                    write_gpr_register(&mut state, destination_register, source_value);
                } else {
                    write_gpr_register(&mut state, accumulator, destination_value);
                }
                state.rip = next_ip;
            }
            Mnemonic::Xadd
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op1_kind() == OpKind::Register =>
            {
                let destination_register = instruction.op0_register();
                let source_register = instruction.op1_register();
                let Some(destination_slice) = gpr_slice(destination_register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(source_slice) = gpr_slice(source_register) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                if destination_slice.width != source_slice.width {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let destination_old = read_gpr_register(&state, destination_register)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let source_old = read_gpr_register(&state, source_register)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                let result =
                    destination_old.wrapping_add(source_old) & destination_slice.mask();
                set_add_flags_width(
                    &mut state,
                    destination_old,
                    source_old,
                    result,
                    destination_slice.width,
                );
                write_gpr_register(&mut state, source_register, destination_old);
                write_gpr_register(&mut state, destination_register, result);
                state.rip = next_ip;
            }
            Mnemonic::Add | Mnemonic::Adc | Mnemonic::Sub | Mnemonic::Sbb | Mnemonic::Cmp
                if instruction.op0_kind() == OpKind::Register =>
            {
                let Some(dst) = gpr_slice(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(lhs) = read_gpr_register(&state, instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let Some(rhs) = read_gpr_operand(&state, &instruction, 1, dst.width) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let result = match mnemonic {
                    Mnemonic::Add => {
                        let result = lhs.wrapping_add(rhs) & dst.mask();
                        set_add_flags_width(&mut state, lhs, rhs, result, dst.width);
                        result
                    }
                    Mnemonic::Adc => {
                        let carry_in = state.carry;
                        let result = (u128::from(lhs) + u128::from(rhs) + carry_in as u128) as u64 & dst.mask();
                        set_adc_flags_width(&mut state, lhs, rhs, carry_in, result, dst.width);
                        result
                    }
                    Mnemonic::Sub | Mnemonic::Cmp => {
                        let result = lhs.wrapping_sub(rhs) & dst.mask();
                        set_sub_flags_width(&mut state, lhs, rhs, result, dst.width);
                        result
                    }
                    Mnemonic::Sbb => {
                        let borrow_in = state.carry;
                        let result = lhs.wrapping_sub(rhs).wrapping_sub(borrow_in as u64) & dst.mask();
                        set_sbb_flags_width(&mut state, lhs, rhs, borrow_in, result, dst.width);
                        result
                    }
                    _ => unreachable!(),
                };
                if mnemonic != Mnemonic::Cmp {
                    write_gpr_register(&mut state, instruction.op0_register(), result);
                }
                state.rip = next_ip;
            }
            Mnemonic::Nop => state.rip = next_ip,
            Mnemonic::Jmp => {
                if instruction.op0_kind() != OpKind::NearBranch64 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                state.rip = checked_branch_target(ip, instruction.near_branch_target(), code_base, code_length)?;
            }
            Mnemonic::Jrcxz => {
                if instruction.op0_kind() != OpKind::NearBranch64 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                if state.gpr[1] == 0 {
                    state.rip =
                        checked_branch_target(ip, instruction.near_branch_target(), code_base, code_length)?;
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
                        checked_branch_target(ip, instruction.near_branch_target(), code_base, code_length)?;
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
                        checked_branch_target(ip, instruction.near_branch_target(), code_base, code_length)?;
                } else {
                    state.rip = next_ip;
                }
            }
            Mnemonic::Push
                if matches!(
                    instruction.op0_kind(),
                    OpKind::Immediate8to64 | OpKind::Immediate32to64
                ) =>
            {
                let value = read_gpr_operand(&state, &instruction, 0, 64)
                    .ok_or(CpuError::UnsupportedInstruction { ip, mnemonic })?;
                push_u64(&mut state, ip, value)?;
                state.rip = next_ip;
            }
            Mnemonic::Push if instruction.op0_kind() == OpKind::Memory => {
                if instruction.memory_size().size() != 8 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                // PUSH reads the source using the pre-decrement stack state.
                let address = memory_address(&state, &instruction, ip)?;
                let value = load_u64(&state, ip, address)?;
                push_u64(&mut state, ip, value)?;
                state.rip = next_ip;
            }
            Mnemonic::Push if instruction.op0_kind() == OpKind::Register => {
                let Some(src) = register_index(instruction.op0_register()) else {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                };
                let value = state.gpr[src];
                push_u64(&mut state, ip, value)?;
                state.rip = next_ip;
            }
            Mnemonic::Pop if instruction.op0_kind() == OpKind::Memory => {
                if instruction.memory_size().size() != 8 {
                    return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                }
                let value = pop_u64(&mut state, ip)?;
                // POP computes an RSP-based destination using the updated RSP.
                let address = memory_address(&state, &instruction, ip)?;
                store_u64(&mut state, ip, address, value)?;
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
                let target = match instruction.op0_kind() {
                    OpKind::NearBranch64 => checked_branch_target(
                        ip, instruction.near_branch_target(), code_base, code_length,
                    )?,
                    OpKind::Register | OpKind::Memory => {
                        let (target, width) = read_gpr_source(&state, &instruction, 0, ip)?;
                        if width != 64 {
                            return Err(CpuError::UnsupportedInstruction { ip, mnemonic });
                        }
                        match &code_source {
                            CodeSource::Mapped { .. } => state.memory
                                .check_access(target, 1, GuestMemoryAccess::Execute)
                                .map_err(|error| map_guest_memory_error(ip, target, 1, error))?,
                            CodeSource::Slice(_) => {
                                checked_branch_target(ip, target, code_base, code_length)?;
                            }
                        }
                        target
                    }
                    _ => return Err(CpuError::UnsupportedInstruction { ip, mnemonic }),
                };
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
                    return Ok(());
                }
                let return_ip = pop_u64(&mut state, ip)?;
                state.call_depth -= 1;
                if return_ip == code_end {
                    state.rip = return_ip;
                    return Ok(());
                }
                state.rip = checked_branch_target(ip, return_ip, code_base, code_length)?;
            }
            _ => return Err(CpuError::UnsupportedInstruction { ip, mnemonic }),
        }
    }

    Err(CpuError::StepLimit)
}

fn checked_branch_target(
    ip: u64,
    target: u64,
    code_base: u64,
    code_length: usize,
) -> Result<u64, CpuError> {
    let code_end = code_base.checked_add(code_length as u64)
        .ok_or(CpuError::InvalidBranchTarget { ip, target })?;
    if target < code_base || target >= code_end {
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
    fn push_memory_reads_before_stack_decrement_and_restores_rsp_after_pop() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x3101));
        assert!(state.write_memory(0x3101, &0x1234_5678_9ABC_DEF0_u64.to_le_bytes()));
        let original_rsp = state.register(Register::RSP).unwrap();

        // push qword ptr [rbx] ; pop rax ; ret
        let result = execute_x86_64(&[0xFF, 0x33, 0x58, 0xC3], state, 6).unwrap();
        assert_eq!(result.rax(), 0x1234_5678_9ABC_DEF0);
        assert_eq!(result.register(Register::RSP), Some(original_rsp));
    }

    #[test]
    fn pop_memory_uses_post_pop_rsp_for_rsp_based_addressing() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, 0xA1B2_C3D4_E5F6_0718));
        assert!(state.set_register(Register::RSP, 0x8000));
        let original_rsp = state.register(Register::RSP).unwrap();

        // push rax ; pop qword ptr [rsp] ; ret
        // POP increments RSP first, so the store address is the original 0x8000.
        let result = execute_x86_64(&[0x50, 0x8F, 0x04, 0x24, 0xC3], state, 6).unwrap();
        assert_eq!(result.register(Register::RSP), Some(original_rsp));
        assert_eq!(
            &result.memory()[0x8000..0x8008],
            &0xA1B2_C3D4_E5F6_0718_u64.to_le_bytes()
        );

        let mut memory_pop = CpuState::new();
        assert!(memory_pop.set_register(Register::RBX, 0x3201));
        assert!(memory_pop.set_register(Register::RAX, 0x8877_6655_4433_2211));
        // The initial stack contains this value at RSP.
        assert!(memory_pop.set_register(Register::RSP, 0x7000));
        assert!(memory_pop.write_memory(0x7000, &0x8877_6655_4433_2211_u64.to_le_bytes()));
        let popped = execute_x86_64(&[0x8F, 0x03, 0xC3], memory_pop, 4).unwrap();
        assert_eq!(
            &popped.memory()[0x3201..0x3209],
            &0x8877_6655_4433_2211_u64.to_le_bytes()
        );
        assert_eq!(popped.register(Register::RSP), Some(0x7008));
    }

    #[test]
    fn interpreter_reads_and_writes_across_separate_high_virtual_memory_regions() {
        use ixr_memory::{GuestAddressSpace, MemoryBudget};

        const CODE_BASE: u64 = 0x4000_0000;
        const IMAGE_DATA_BASE: u64 = 0x1_4000_0000;
        const STACK_BASE: u64 = 0x7000_0000;
        let budget = MemoryBudget::new(0x4004);
        let mut space = GuestAddressSpace::new();
        space.map_region(&budget, CODE_BASE, 0x1000).unwrap();
        space.map_region(&budget, IMAGE_DATA_BASE, 0x2000).unwrap();
        space.map_region(&budget, STACK_BASE, 0x1000).unwrap();

        // jmp over mov eax,1 ; mov rbx,0x140001000 ; mov eax,42 ;
        // mov [rbx],eax ; ret. The short branch target is CODE_BASE + 7.
        let code = [
            0xEB, 0x05,
            0xB8, 0x01, 0x00, 0x00, 0x00,
            0x48, 0xBB, 0x00, 0x10, 0x00, 0x40, 0x01, 0x00, 0x00, 0x00,
            0xB8, 0x2A, 0x00, 0x00, 0x00,
            0x89, 0x03,
            0xC3,
        ];
        space.region_mut(CODE_BASE, 0x1000).unwrap().write(CODE_BASE, &code).unwrap();
        space.protect_range(CODE_BASE, code.len(), ixr_memory::GuestPageProtection::READ_EXECUTE).unwrap();
        let mut state = CpuState::try_with_address_space(space, STACK_BASE + 0x1000).unwrap();
        execute_x86_64_mapped_in_place(CODE_BASE, code.len(), &mut state, 16).unwrap();
        assert_eq!(state.rax(), 42);
        assert_eq!(state.instruction_pointer(), CODE_BASE + code.len() as u64);
        assert_eq!(state.guest_region_count(), 3);

        let mut retained_space = state.into_address_space();
        let mut stored = [0_u8; 4];
        retained_space.read(IMAGE_DATA_BASE + 0x1000, &mut stored).unwrap();
        assert_eq!(u32::from_le_bytes(stored), 42);
        assert_eq!(budget.used_bytes(), 0x4004);
        drop(retained_space);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn mapped_execution_rejects_unmapped_instruction_fetch_ranges() {
        use ixr_memory::{GuestAddressSpace, MemoryBudget};

        const STACK_BASE: u64 = 0x7000_0000;
        const CODE_BASE: u64 = 0x4000_0000;
        let budget = MemoryBudget::new(0x1000);
        let mut space = GuestAddressSpace::new();
        space.map_region(&budget, STACK_BASE, 0x800).unwrap();
        let mut state = CpuState::try_with_address_space(space, STACK_BASE + 0x800).unwrap();

        assert!(matches!(
            execute_x86_64_mapped_in_place(CODE_BASE, 4, &mut state, 4),
            Err(CpuError::MemoryOutOfBounds {
                address: CODE_BASE,
                size: 4,
                ..
            })
        ));
    }

    #[test]
    fn mapped_execution_rejects_non_executable_guest_pages() {
        use ixr_memory::{GuestAddressSpace, MemoryBudget};

        const CODE_BASE: u64 = 0x4000_0000;
        const STACK_BASE: u64 = 0x7000_0000;
        let budget = MemoryBudget::new(0x1802);
        let mut space = GuestAddressSpace::new();
        space.map_region(&budget, CODE_BASE, 0x1000).unwrap();
        space.map_region(&budget, STACK_BASE, 0x800).unwrap();
        space.region_mut(CODE_BASE, 0x1000).unwrap()
            .write(CODE_BASE, &[0xC3]).unwrap();
        let mut state = CpuState::try_with_address_space(space, STACK_BASE + 0x800).unwrap();

        assert!(matches!(
            execute_x86_64_mapped_in_place(CODE_BASE, 1, &mut state, 4),
            Err(CpuError::MemoryProtectionViolation {
                ip: CODE_BASE,
                address: CODE_BASE,
                size: 1,
                access: GuestMemoryAccess::Execute,
            })
        ));
    }

    #[test]
    fn windows_x64_call_frame_uses_registers_shadow_space_stack_args_and_alignment() {
        // Sum RCX/RDX/R8/R9 and three stack arguments at +0x28/+0x30/+0x38.
        // Load each stack value with MOV, then add through R10; the final RET
        // is the caller's return trampoline.
        let code = [
            0x48, 0x89, 0xC8,
            0x48, 0x01, 0xD0,
            0x4C, 0x01, 0xC0,
            0x4C, 0x01, 0xC8,
            0x4C, 0x8B, 0x54, 0x24, 0x28,
            0x4C, 0x01, 0xD0,
            0x4C, 0x8B, 0x54, 0x24, 0x30,
            0x4C, 0x01, 0xD0,
            0x4C, 0x8B, 0x54, 0x24, 0x38,
            0x4C, 0x01, 0xD0,
            0xC3,
            0xC3,
        ];
        let mut state = CpuState::new();
        state.prepare_windows_x64_call(0, 37, &[1, 2, 3, 4, 5, 6, 7]).unwrap();

        let entry_rsp = state.register(Register::RSP).unwrap() as usize;
        assert_eq!(entry_rsp % 16, 8, "Windows x64 callee-entry RSP alignment");
        assert_eq!(state.register(Register::RCX), Some(1));
        assert_eq!(state.register(Register::RDX), Some(2));
        assert_eq!(state.register(Register::R8), Some(3));
        assert_eq!(state.register(Register::R9), Some(4));
        assert_eq!(
            u64::from_le_bytes(state.memory()[entry_rsp..entry_rsp + 8].try_into().unwrap()),
            37
        );
        assert_eq!(&state.memory()[entry_rsp + 8..entry_rsp + 40], &[0; 32]);
        assert_eq!(
            u64::from_le_bytes(state.memory()[entry_rsp + 40..entry_rsp + 48].try_into().unwrap()),
            5
        );
        assert_eq!(
            u64::from_le_bytes(state.memory()[entry_rsp + 48..entry_rsp + 56].try_into().unwrap()),
            6
        );
        assert_eq!(
            u64::from_le_bytes(state.memory()[entry_rsp + 56..entry_rsp + 64].try_into().unwrap()),
            7
        );

        let result = execute_x86_64(&code, state, 32).unwrap();
        assert_eq!(result.rax(), 28);
        assert_eq!(result.register(Register::RSP), Some((entry_rsp + 8) as u64));
        assert_eq!(result.call_depth, 0);
        assert_eq!(result.instruction_pointer(), code.len() as u64);
    }

    #[test]
    fn windows_x64_call_frame_rejects_stack_arguments_that_exceed_guest_memory() {
        let mut state = CpuState::new();
        let arguments = vec![0_u64; DEFAULT_MEMORY_SIZE / 8 + 1];
        assert!(matches!(
            state.prepare_windows_x64_call(0, 1, &arguments),
            Err(CpuError::CallFrameTooLarge { .. })
        ));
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
    fn gs_segment_override_adds_guest_gs_base_to_memory_address() {
        let mut state = CpuState::new();
        let budget = MemoryBudget::new(0x1000);
        state.map_guest_memory_region(&budget, 0x1_0000, 0x1000).unwrap();
        state.set_gs_base(0x1_0000);
        let expected = 0x1122_3344_5566_7788u64;
        assert!(state.write_memory(0x1_0060, &expected.to_le_bytes()));

        // mov rax, qword ptr gs:[0x60] ; ret
        let result = execute_x86_64(
            &[0x65, 0x48, 0x8B, 0x04, 0x25, 0x60, 0x00, 0x00, 0x00, 0xC3],
            state,
            4,
        ).unwrap();
        assert_eq!(result.rax(), expected);
        assert_eq!(result.gs_base(), 0x1_0000);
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
    fn lea_supports_32_and_16bit_destination_aliases() {
        let mut dword_state = CpuState::new();
        assert!(dword_state.set_register(Register::RAX, 0x1122_3344_5566_7788));
        assert!(dword_state.set_register(Register::RBX, 0x1000));
        assert!(dword_state.set_register(Register::RCX, 3));
        // lea eax,[rbx+rcx*4+0x20] — writing EAX clears RAX's upper half.
        let dword = execute_x86_64(&[0x8D, 0x44, 0x8B, 0x20, 0xC3], dword_state, 4).unwrap();
        assert_eq!(dword.register(Register::RAX), Some(0x102C));

        let mut word_state = CpuState::new();
        assert!(word_state.set_register(Register::RAX, 0x1122_3344_5566_7788));
        assert!(word_state.set_register(Register::RBX, 0x1000));
        assert!(word_state.set_register(Register::RCX, 3));
        // lea ax,[rbx+rcx*2+8] — only AX is replaced.
        let word = execute_x86_64(
            &[0x66, 0x8D, 0x44, 0x4B, 0x08, 0xC3],
            word_state,
            4,
        )
        .unwrap();
        assert_eq!(word.rax(), 0x1122_3344_5566_100E);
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
    fn movd_transfers_low_32bits_between_gpr_xmm_and_memory() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, 0x1122_3344_5566_7788));
        assert!(state.set_register(Register::RBX, 0x4301));
        assert!(state.set_xmm_register(Register::XMM0, [0xFF; 16]));
        // movd xmm0,eax ; movd ecx,xmm0 ; movd [rbx],xmm0
        let code = [
            0x66, 0x0F, 0x6E, 0xC0,
            0x66, 0x0F, 0x7E, 0xC1,
            0x66, 0x0F, 0x7E, 0x03,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 8).unwrap();
        assert_eq!(
            result.xmm_register(Register::XMM0),
            Some([0x88, 0x77, 0x66, 0x55, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        );
        assert_eq!(result.register(Register::RCX), Some(0x5566_7788));
        assert_eq!(&result.memory()[0x4301..0x4305], &[0x88, 0x77, 0x66, 0x55]);
    }

    #[test]
    fn movq_transfers_low_64bits_between_memory_gpr_and_xmm() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x4401));
        assert!(state.write_memory(0x4401, &0x1122_3344_5566_7788_u64.to_le_bytes()));
        assert!(state.set_xmm_register(Register::XMM0, [0xFF; 16]));
        // movq xmm0,[rbx] ; movq rcx,xmm0 ; movq [rbx+8],xmm0
        let code = [
            0x66, 0x48, 0x0F, 0x6E, 0x03,
            0x66, 0x48, 0x0F, 0x7E, 0xC1,
            0x66, 0x48, 0x0F, 0x7E, 0x43, 0x08,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 8).unwrap();
        assert_eq!(
            result.xmm_register(Register::XMM0),
            Some([0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0, 0, 0, 0, 0, 0, 0, 0])
        );
        assert_eq!(result.register(Register::RCX), Some(0x1122_3344_5566_7788));
        assert_eq!(
            &result.memory()[0x4409..0x4411],
            &0x1122_3344_5566_7788_u64.to_le_bytes()
        );
    }

    #[test]
    fn movdqa_supports_register_and_aligned_memory_transfers() {
        let expected: [u8; 16] = core::array::from_fn(|index| (0xA0 + index) as u8);
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x4000));
        assert!(state.set_xmm_register(Register::XMM1, expected));
        // movdqa [rbx],xmm1 ; movdqa xmm0,[rbx] ; movdqa xmm2,xmm0 ; ret
        let code = [
            0x66, 0x0F, 0x7F, 0x0B,
            0x66, 0x0F, 0x6F, 0x03,
            0x66, 0x0F, 0x6F, 0xD0,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 8).unwrap();
        assert_eq!(result.xmm_register(Register::XMM0), Some(expected));
        assert_eq!(result.xmm_register(Register::XMM2), Some(expected));
        assert_eq!(&result.memory()[0x4000..0x4010], &expected);
    }

    #[test]
    fn movdqa_rejects_unaligned_memory_while_movdqu_accepts_it() {
        let mut aligned_state = CpuState::new();
        assert!(aligned_state.set_register(Register::RBX, 0x4101));
        assert!(aligned_state.write_memory(0x4101, &[0x5A; 16]));
        assert!(matches!(
            execute_x86_64(&[0x66, 0x0F, 0x6F, 0x03, 0xC3], aligned_state, 4),
            Err(CpuError::MemoryMisaligned {
                address: 0x4101,
                alignment: 16,
                ..
            })
        ));

        let mut unaligned_state = CpuState::new();
        assert!(unaligned_state.set_register(Register::RBX, 0x4101));
        assert!(unaligned_state.write_memory(0x4101, &[0x5A; 16]));
        let unaligned = execute_x86_64(
            &[0xF3, 0x0F, 0x6F, 0x03, 0xC3],
            unaligned_state,
            4,
        ).unwrap();
        assert_eq!(unaligned.xmm_register(Register::XMM0), Some([0x5A; 16]));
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
    fn packed_sse2_shifts_support_logical_arithmetic_and_overflow_counts() {
        let mut logical_state = CpuState::new();
        let mut words = [0_u8; 16];
        for (lane, value) in [0x8001_u16, 0xFFFF, 0x0003, 0x4000, 0x8000, 0x0001, 0xAAAA, 0x5555]
            .into_iter()
            .enumerate()
        {
            words[lane * 2..lane * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        assert!(logical_state.set_xmm_register(Register::XMM0, words));
        // psrlw xmm0,1
        let logical =
            execute_x86_64(&[0x66, 0x0F, 0x71, 0xD0, 0x01, 0xC3], logical_state, 4).unwrap();
        let output = logical.xmm_register(Register::XMM0).unwrap();
        let first = u16::from_le_bytes(output[..2].try_into().unwrap());
        let second = u16::from_le_bytes(output[2..4].try_into().unwrap());
        assert_eq!(first, 0x4000);
        assert_eq!(second, 0x7FFF);

        let mut arithmetic_state = CpuState::new();
        let mut signed_words = [0_u8; 16];
        for (lane, value) in [0x8000_u16, 0x7FFF, 0xFFFF, 0x0001, 0x9000, 0x0000, 0xAAAA, 0x5555]
            .into_iter()
            .enumerate()
        {
            signed_words[lane * 2..lane * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        assert!(arithmetic_state.set_xmm_register(Register::XMM1, signed_words));
        // psraw xmm1,15: negative values sign-fill; positive values become zero.
        let arithmetic =
            execute_x86_64(&[0x66, 0x0F, 0x71, 0xE1, 0x0F, 0xC3], arithmetic_state, 4).unwrap();
        let result = arithmetic.xmm_register(Register::XMM1).unwrap();
        assert_eq!(&result[..2], &[0xFF, 0xFF]);
        assert_eq!(&result[2..4], &[0x00, 0x00]);
        assert_eq!(&result[4..6], &[0xFF, 0xFF]);

        let mut over_count_state = CpuState::new();
        assert!(over_count_state.set_xmm_register(Register::XMM2, [0xFF; 16]));
        // psll dword lanes by 32 => zero in each lane.
        let over_count =
            execute_x86_64(&[0x66, 0x0F, 0x72, 0xF2, 0x20, 0xC3], over_count_state, 4).unwrap();
        assert_eq!(over_count.xmm_register(Register::XMM2), Some([0; 16]));
    }

    #[test]
    fn sse2_byte_shifts_move_the_whole_xmm_register() {
        let original: [u8; 16] = core::array::from_fn(|index| index as u8);

        let mut right_state = CpuState::new();
        assert!(right_state.set_xmm_register(Register::XMM3, original));
        // psrldq xmm3,3
        let right =
            execute_x86_64(&[0x66, 0x0F, 0x73, 0xDB, 0x03, 0xC3], right_state, 4).unwrap();
        assert_eq!(
            right.xmm_register(Register::XMM3),
            Some([3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0, 0, 0])
        );

        let mut left_state = CpuState::new();
        assert!(left_state.set_xmm_register(Register::XMM4, original));
        // pslldq xmm4,2
        let left =
            execute_x86_64(&[0x66, 0x0F, 0x73, 0xFC, 0x02, 0xC3], left_state, 4).unwrap();
        assert_eq!(
            left.xmm_register(Register::XMM4),
            Some([0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13])
        );

        let mut zero_state = CpuState::new();
        assert!(zero_state.set_xmm_register(Register::XMM4, original));
        // pslldq xmm4,16 clears the whole register.
        let zero =
            execute_x86_64(&[0x66, 0x0F, 0x73, 0xFC, 0x10, 0xC3], zero_state, 4).unwrap();
        assert_eq!(zero.xmm_register(Register::XMM4), Some([0; 16]));
    }

    #[test]
    fn pshuflw_and_pshufhw_reorder_only_the_selected_word_half() {
        let source_words = [0_u16, 1, 2, 3, 4, 5, 6, 7];
        let mut source = [0_u8; 16];
        for (lane, value) in source_words.into_iter().enumerate() {
            source[lane * 2..lane * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }

        let mut low_state = CpuState::new();
        assert!(low_state.set_xmm_register(Register::XMM1, source));
        // pshuflw xmm0,xmm1,0x1B reverses low words; high words are copied.
        let low = execute_x86_64(
            &[0xF2, 0x0F, 0x70, 0xC1, 0x1B, 0xC3],
            low_state,
            4,
        )
        .unwrap();
        let low_bytes = low.xmm_register(Register::XMM0).unwrap();
        let low_words: Vec<u16> = low_bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(low_words, vec![3, 2, 1, 0, 4, 5, 6, 7]);

        let mut high_state = CpuState::new();
        assert!(high_state.set_xmm_register(Register::XMM1, source));
        // pshufhw xmm0,xmm1,0x1B reverses high words; low words are copied.
        let high = execute_x86_64(
            &[0xF3, 0x0F, 0x70, 0xC1, 0x1B, 0xC3],
            high_state,
            4,
        )
        .unwrap();
        let high_bytes = high.xmm_register(Register::XMM0).unwrap();
        let high_words: Vec<u16> = high_bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(high_words, vec![0, 1, 2, 3, 7, 6, 5, 4]);
    }

    #[test]
    fn pshuflw_accepts_a_bounded_memory_source() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x4501));
        let source_words = [0x1111_u16, 0x2222, 0x3333, 0x4444, 0xAAAA, 0xBBBB, 0xCCCC, 0xDDDD];
        let source: [u8; 16] = source_words
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(state.write_memory(0x4501, &source));
        // pshuflw xmm0,[rbx],0x00 broadcasts the first low word.
        let result = execute_x86_64(
            &[0xF2, 0x0F, 0x70, 0x03, 0x00, 0xC3],
            state,
            4,
        )
        .unwrap();
        let bytes = result.xmm_register(Register::XMM0).unwrap();
        let words: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(words, vec![
            0x1111, 0x1111, 0x1111, 0x1111,
            0xAAAA, 0xBBBB, 0xCCCC, 0xDDDD
        ]);
    }

    #[test]
    fn pshufd_selects_and_repeats_source_dword_lanes() {
        let mut state = CpuState::new();
        let mut source = [0_u8; 16];
        for (lane, value) in [0x1111_1111_u32, 0x2222_2222, 0x3333_3333, 0x4444_4444]
            .into_iter()
            .enumerate()
        {
            source[lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert!(state.set_xmm_register(Register::XMM1, source));
        // pshufd xmm0,xmm1,0x1B reverses the four dword lanes.
        let result =
            execute_x86_64(&[0x66, 0x0F, 0x70, 0xC1, 0x1B, 0xC3], state, 4).unwrap();
        let actual = result.xmm_register(Register::XMM0).unwrap();
        let mut expected = [0_u8; 16];
        for (lane, value) in [0x4444_4444_u32, 0x3333_3333, 0x2222_2222, 0x1111_1111]
            .into_iter()
            .enumerate()
        {
            expected[lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(actual, expected);

        // Control byte 0x00 broadcasts source dword zero to every lane.
        let broadcast =
            execute_x86_64(&[0x66, 0x0F, 0x70, 0xC1, 0x00, 0xC3], {
                let mut state = CpuState::new();
                assert!(state.set_xmm_register(Register::XMM1, source));
                state
            }, 4)
            .unwrap();
        assert_eq!(broadcast.xmm_register(Register::XMM0), Some([0x11, 0x11, 0x11, 0x11].repeat(4).try_into().unwrap()));
    }

    #[test]
    fn pshufd_accepts_unaligned_bounded_memory_sources() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x3801));
        let source: [u8; 16] = [10_u32, 20, 30, 40]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(state.write_memory(0x3801, &source));
        // pshufd xmm0,[rbx],0x29 => lanes [1,2,2,0].
        let result =
            execute_x86_64(&[0x66, 0x0F, 0x70, 0x03, 0x29, 0xC3], state, 4).unwrap();
        let output = result.xmm_register(Register::XMM0).unwrap();
        let expected: [u8; 16] = [20_u32, 30, 30, 10]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert_eq!(output, expected);
    }

    #[test]
    fn punpck_low_high_interleave_each_integer_lane_width() {
        let lhs: [u8; 16] = core::array::from_fn(|index| index as u8);
        let rhs: [u8; 16] = core::array::from_fn(|index| (index + 16) as u8);
        for (opcode, lane_width, high_half) in [
            (0x60_u8, 1_usize, false),
            (0x61, 2, false),
            (0x62, 4, false),
            (0x6C, 8, false),
            (0x68, 1, true),
            (0x69, 2, true),
            (0x6A, 4, true),
            (0x6D, 8, true),
        ] {
            let mut state = CpuState::new();
            assert!(state.set_xmm_register(Register::XMM0, lhs));
            assert!(state.set_xmm_register(Register::XMM1, rhs));
            let code = [0x66, 0x0F, opcode, 0xC1, 0xC3];
            let result = execute_x86_64(&code, state, 4).unwrap();
            let actual = result.xmm_register(Register::XMM0).unwrap();
            let mut expected = [0_u8; 16];
            let half_start = if high_half { 8 } else { 0 };
            for lane in 0..(8 / lane_width) {
                let src = half_start + lane * lane_width;
                let out = lane * lane_width * 2;
                expected[out..out + lane_width]
                    .copy_from_slice(&lhs[src..src + lane_width]);
                expected[out + lane_width..out + lane_width * 2]
                    .copy_from_slice(&rhs[src..src + lane_width]);
            }
            assert_eq!(actual, expected, "PUNPCK opcode {opcode:#04x}");
        }
    }

    #[test]
    fn punpck_memory_source_uses_a_bounded_128bit_read() {
        let lhs: [u8; 16] = core::array::from_fn(|index| index as u8);
        let rhs: [u8; 16] = core::array::from_fn(|index| (index + 16) as u8);
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x3701));
        assert!(state.set_xmm_register(Register::XMM0, lhs));
        assert!(state.write_memory(0x3701, &rhs));
        // punpcklqdq xmm0,[rbx]
        let result = execute_x86_64(&[0x66, 0x0F, 0x6C, 0x03, 0xC3], state, 4).unwrap();
        assert_eq!(
            result.xmm_register(Register::XMM0),
            Some([
                0, 1, 2, 3, 4, 5, 6, 7,
                16, 17, 18, 19, 20, 21, 22, 23
            ])
        );
    }

    #[test]
    fn pcmpeqb_pcmpeqw_and_pcmpeqd_generate_lane_masks() {
        let mut byte_state = CpuState::new();
        let lhs = [1_u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let rhs = [1_u8, 0, 3, 0, 5, 0, 7, 0, 9, 0, 11, 0, 13, 0, 15, 0];
        assert!(byte_state.set_xmm_register(Register::XMM0, lhs));
        assert!(byte_state.set_xmm_register(Register::XMM1, rhs));
        let byte = execute_x86_64(&[0x66, 0x0F, 0x74, 0xC1, 0xC3], byte_state, 4).unwrap();
        assert_eq!(
            byte.xmm_register(Register::XMM0),
            Some([
                0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0,
                0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0
            ])
        );

        let mut word_state = CpuState::new();
        let words_left = [0x34_u8, 0x12, 0xCD, 0xAB, 0x78, 0x56, 0xEF, 0xBE,
            1, 0, 2, 0, 3, 0, 4, 0];
        let words_right = [0x34_u8, 0x12, 0x00, 0x00, 0x78, 0x56, 0x00, 0x00,
            1, 0, 0, 0, 3, 0, 0, 0];
        assert!(word_state.set_xmm_register(Register::XMM0, words_left));
        assert!(word_state.set_xmm_register(Register::XMM1, words_right));
        let word = execute_x86_64(&[0x66, 0x0F, 0x75, 0xC1, 0xC3], word_state, 4).unwrap();
        assert_eq!(
            word.xmm_register(Register::XMM0),
            Some([
                0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0,
                0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0
            ])
        );

        let mut dword_state = CpuState::new();
        let dwords_left = [1_u8, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0];
        let dwords_right = [1_u8, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0];
        assert!(dword_state.set_xmm_register(Register::XMM0, dwords_left));
        assert!(dword_state.set_xmm_register(Register::XMM1, dwords_right));
        let dword = execute_x86_64(&[0x66, 0x0F, 0x76, 0xC1, 0xC3], dword_state, 4).unwrap();
        assert_eq!(
            dword.xmm_register(Register::XMM0),
            Some([
                0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0,
                0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0
            ])
        );
    }

    #[test]
    fn pmovmskb_extracts_byte_sign_bits_and_zero_extends_eax() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, u64::MAX));
        let bytes = [
            0x80_u8, 0x01, 0xFF, 0x00, 0x7F, 0x80, 0x00, 0x80,
            0x01, 0x7F, 0x00, 0xFF, 0x01, 0x00, 0x7F, 0x80,
        ];
        assert!(state.set_xmm_register(Register::XMM0, bytes));
        // High bits at byte positions 0,2,5,7,11,15 => 0x88A5.
        let result = execute_x86_64(&[0x66, 0x0F, 0xD7, 0xC0, 0xC3], state, 4).unwrap();
        assert_eq!(result.register(Register::RAX), Some(0x88A5));
    }

    #[test]
    fn packed_integer_add_sub_support_all_sse2_lane_widths() {
        let lhs = [0xFF_u8; 16];
        let rhs = [0x01_u8; 16];
        for (opcode, lane_width, is_add) in [
            (0xFC_u8, 1_usize, true),
            (0xFD, 2, true),
            (0xFE, 4, true),
            (0xD4, 8, true),
            (0xF8, 1, false),
            (0xF9, 2, false),
            (0xFA, 4, false),
            (0xFB, 8, false),
        ] {
            let mut state = CpuState::new();
            assert!(state.set_xmm_register(Register::XMM0, lhs));
            assert!(state.set_xmm_register(Register::XMM1, rhs));
            let code = [0x66, 0x0F, opcode, 0xC1, 0xC3];
            let result = execute_x86_64(&code, state, 4).unwrap();
            let output = result.xmm_register(Register::XMM0).unwrap();
            let expected: [u8; 16] = core::array::from_fn(|index| {
                let lane_start = (index / lane_width) * lane_width;
                let mut left_value = 0_u64;
                let mut right_value = 0_u64;
                for byte in 0..lane_width {
                    left_value |= u64::from(lhs[lane_start + byte]) << (byte * 8);
                    right_value |= u64::from(rhs[lane_start + byte]) << (byte * 8);
                }
                let bits = lane_width * 8;
                let mask = if bits == 64 { u64::MAX } else { (1_u64 << bits) - 1 };
                let lane_result = if is_add {
                    left_value.wrapping_add(right_value) & mask
                } else {
                    left_value.wrapping_sub(right_value) & mask
                };
                ((lane_result >> ((index - lane_start) * 8)) & 0xFF) as u8
            });
            assert_eq!(output, expected, "opcode {opcode:#04x}");
        }
    }

    #[test]
    fn packed_bitwise_sse2_operations_support_register_and_memory_sources() {
        let lhs = [0xAA_u8; 16];
        let rhs = [0x55_u8; 16];
        for (opcode, expected) in [
            (0xDB_u8, [0x00_u8; 16]), // pand
            (0xEB, [0xFF_u8; 16]),     // por
            (0xDF, [0x55_u8; 16]),     // pandn = !lhs & rhs
            (0xEF, [0xFF_u8; 16]),     // pxor
        ] {
            let mut state = CpuState::new();
            assert!(state.set_xmm_register(Register::XMM0, lhs));
            assert!(state.set_xmm_register(Register::XMM1, rhs));
            let code = [0x66, 0x0F, opcode, 0xC1, 0xC3];
            let result = execute_x86_64(&code, state, 4).unwrap();
            assert_eq!(result.xmm_register(Register::XMM0), Some(expected));
        }

        let mut memory_state = CpuState::new();
        assert!(memory_state.set_register(Register::RBX, 0x3601));
        assert!(memory_state.set_xmm_register(Register::XMM0, lhs));
        assert!(memory_state.write_memory(0x3601, &rhs));
        // pandn xmm0,[rbx]
        let memory =
            execute_x86_64(&[0x66, 0x0F, 0xDF, 0x03, 0xC3], memory_state, 4).unwrap();
        assert_eq!(memory.xmm_register(Register::XMM0), Some([0x55_u8; 16]));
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
    fn public_register_api_observes_alias_width_and_write_rules() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, 0x1122_3344_5566_7788));
        assert_eq!(state.register(Register::EAX), Some(0x5566_7788));
        assert_eq!(state.register(Register::AX), Some(0x7788));
        assert_eq!(state.register(Register::AL), Some(0x88));
        assert_eq!(state.register(Register::AH), Some(0x77));

        assert!(state.set_register(Register::AH, 0xAB));
        assert_eq!(state.register(Register::RAX), Some(0x1122_3344_5566_AB88));
        assert!(state.set_register(Register::AX, 0xCDEF));
        assert_eq!(state.register(Register::RAX), Some(0x1122_3344_5566_CDEF));
        assert!(state.set_register(Register::EAX, 0xAABB_CCDD));
        assert_eq!(state.register(Register::RAX), Some(0x0000_0000_AABB_CCDD));

        assert!(state.set_register(Register::R8D, 0x1234_5678));
        assert_eq!(state.register(Register::R8), Some(0x1234_5678));
    }

    #[test]
    fn mov_ax_al_and_ah_preserve_unmodified_parent_register_bits() {
        // mov rax,0x1122334455667788 ; mov ax,0xABCD ; mov al,0xEF
        // mov ah,0xBE ; ret
        let code = [
            0x48, 0xB8, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
            0x66, 0xB8, 0xCD, 0xAB,
            0xB0, 0xEF,
            0xB4, 0xBE,
            0xC3,
        ];
        let result = execute_x86_64(&code, CpuState::new(), 12).unwrap();
        assert_eq!(result.rax(), 0x1122_3344_5566_BEEF);
    }

    #[test]
    fn arithmetic_and_compare_instructions_support_guest_memory_destinations() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x2101));
        assert!(state.set_register(Register::AL, 1));
        assert!(state.set_register(Register::CX, 2));
        assert!(state.set_register(Register::EDX, 0x8000_0000));
        assert!(state.write_memory(0x2101, &[0x7F, 0, 1, 0, 0, 0, 0, 0]));

        // add byte ptr [rbx],al ; sub word ptr [rbx+2],cx ; cmp dword ptr [rbx+4],edx ; ret
        let code = [
            0x00, 0x03,
            0x66, 0x29, 0x4B, 0x02,
            0x39, 0x53, 0x04,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 8).unwrap();
        assert_eq!(result.memory()[0x2101], 0x80);
        assert_eq!(&result.memory()[0x2103..0x2105], &[0xFF, 0xFF]);
        // CMP is non-destructive. 0x00000000 - 0x80000000 wraps to
        // 0x80000000, setting CF, SF and OF at the 32-bit operation width.
        assert_eq!(&result.memory()[0x2105..0x2109], &[0, 0, 0, 0]);
        assert!(result.carry);
        assert!(result.sign);
        assert!(result.overflow);
        assert!(!result.zero);

        // Isolate the byte ADD flags (signed 0x7F + 1 => 0x80, signed overflow).
        let mut add_state = CpuState::new();
        assert!(add_state.set_register(Register::RBX, 0x2101));
        assert!(add_state.set_register(Register::AL, 1));
        assert!(add_state.write_memory(0x2101, &[0x7F]));
        let add = execute_x86_64(&[0x00, 0x03, 0xC3], add_state, 4).unwrap();
        assert!(add.sign);
        assert!(add.overflow);
        assert!(!add.carry);
        assert!(!add.zero);

        // A 16-bit borrow must set CF at the operation width.
        let mut sub_state = CpuState::new();
        assert!(sub_state.set_register(Register::RBX, 0x2201));
        assert!(sub_state.set_register(Register::CX, 2));
        assert!(sub_state.write_memory(0x2201, &[1, 0]));
        let sub = execute_x86_64(&[0x66, 0x29, 0x0B, 0xC3], sub_state, 4).unwrap();
        assert_eq!(&sub.memory()[0x2201..0x2203], &[0xFF, 0xFF]);
        assert!(sub.carry);
        assert!(sub.sign);
    }

    #[test]
    fn logic_and_test_instructions_support_guest_memory_destinations() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x2301));
        assert!(state.set_register(Register::EAX, 0x0F0F_00FF));
        assert!(state.write_memory(0x2301, &[
            0xFF, 0x00, 0xFF, 0x00,
            0x01, 0x00, 0x00, 0x00,
            0xAA, 0x55, 0xAA, 0x55,
        ]));

        // and dword ptr [rbx],eax ; or dword ptr [rbx+4],1
        // xor dword ptr [rbx+8],eax ; test dword ptr [rbx+8],eax ; ret
        let code = [
            0x21, 0x03,
            0x83, 0x4B, 0x04, 0x01,
            0x31, 0x43, 0x08,
            0x85, 0x43, 0x08,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 12).unwrap();
        assert_eq!(&result.memory()[0x2301..0x2305], &[0xFF, 0x00, 0x0F, 0x00]);
        assert_eq!(&result.memory()[0x2305..0x2309], &[0x01, 0x00, 0x00, 0x00]);
        assert_eq!(&result.memory()[0x2309..0x230D], &[0x55, 0x55, 0xA5, 0x5A]);
        // TEST must not modify the memory operand and this value has nonzero
        // overlap with EAX, so ZF remains clear.
        assert!(!result.zero);
    }

    #[test]
    fn mov_immediate_stores_8_16_32_and_sign_extended_64bit_values() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x2901));
        assert!(state.write_memory(0x2901, &[0; 16]));

        // mov byte [rbx],0xAB
        // mov word [rbx+2],0x1234
        // mov dword [rbx+4],0x12345678
        // mov qword [rbx+8],-1 (sign-extended imm32)
        let code = [
            0xC6, 0x03, 0xAB,
            0x66, 0xC7, 0x43, 0x02, 0x34, 0x12,
            0xC7, 0x43, 0x04, 0x78, 0x56, 0x34, 0x12,
            0x48, 0xC7, 0x43, 0x08, 0xFF, 0xFF, 0xFF, 0xFF,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 12).unwrap();
        assert_eq!(result.memory()[0x2901], 0xAB);
        assert_eq!(&result.memory()[0x2903..0x2905], &[0x34, 0x12]);
        assert_eq!(&result.memory()[0x2905..0x2909], &[0x78, 0x56, 0x34, 0x12]);
        assert_eq!(&result.memory()[0x2909..0x2911], &[0xFF; 8]);
    }

    #[test]
    fn push_immediate_sign_extends_and_shares_the_virtual_stack() {
        let state = CpuState::new();
        let original_rsp = state.register(Register::RSP).unwrap();
        // push imm8 -1 ; push imm32 0x12345678 ; pop rax ; pop rbx ; ret
        let code = [
            0x6A, 0xFF,
            0x68, 0x78, 0x56, 0x34, 0x12,
            0x58,
            0x5B,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 8).unwrap();
        assert_eq!(result.register(Register::RAX), Some(0x1234_5678));
        assert_eq!(result.register(Register::RBX), Some(u64::MAX));
        assert_eq!(result.register(Register::RSP), Some(original_rsp));
    }

    #[test]
    fn bswap_reverses_32_and_64bit_register_bytes_without_changing_flags() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, 0xAABB_CCDD_1122_3344));
        assert!(state.set_register(Register::R8, 0x0102_0304_0506_0708));
        state.zero = true;
        state.carry = true;
        state.sign = true;
        state.overflow = true;
        state.parity = true;

        // bswap eax ; bswap r8
        let result = execute_x86_64(
            &[0x0F, 0xC8, 0x49, 0x0F, 0xC8, 0xC3],
            state,
            6,
        )
        .unwrap();
        assert_eq!(result.register(Register::RAX), Some(0x4433_2211));
        assert_eq!(result.register(Register::R8), Some(0x0807_0605_0403_0201));
        assert!(result.zero && result.carry && result.sign && result.overflow && result.parity);
    }

    #[test]
    fn bsf_bsr_find_lowest_and_highest_set_bit_indices() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, 0x8000_0100));
        assert!(state.set_register(Register::RCX, 0xAAAA_AAAA));
        assert!(state.set_register(Register::RDX, 0xBBBB_BBBB));
        state.carry = true;
        state.sign = true;
        state.overflow = true;
        state.parity = true;

        // bsf ecx,eax => 8 ; bsr edx,eax => 31
        let result = execute_x86_64(
            &[0x0F, 0xBC, 0xC8, 0x0F, 0xBD, 0xD0, 0xC3],
            state,
            6,
        )
        .unwrap();
        assert_eq!(result.register(Register::RCX), Some(8));
        assert_eq!(result.register(Register::RDX), Some(31));
        assert!(!result.zero);
        assert!(result.carry && result.sign && result.overflow && result.parity);
    }

    #[test]
    fn bsf_bsr_zero_and_memory_sources_follow_bounded_rules() {
        let mut zero_state = CpuState::new();
        assert!(zero_state.set_register(Register::EAX, 0));
        assert!(zero_state.set_register(Register::ECX, 0x1234_5678));
        zero_state.carry = true;
        zero_state.sign = true;
        let zero = execute_x86_64(&[0x0F, 0xBC, 0xC8, 0xC3], zero_state, 4).unwrap();
        assert_eq!(zero.register(Register::RCX), Some(0x1234_5678));
        assert!(zero.zero);
        assert!(zero.carry && zero.sign);

        let mut memory_state = CpuState::new();
        assert!(memory_state.set_register(Register::RBX, 0x2E01));
        assert!(memory_state.write_memory(0x2E01, &0x0000_4000_u32.to_le_bytes()));
        // bsf eax,dword ptr [rbx] => bit index 14
        let memory = execute_x86_64(&[0x0F, 0xBC, 0x03, 0xC3], memory_state, 4).unwrap();
        assert_eq!(memory.register(Register::RAX), Some(14));
        assert!(!memory.zero);
    }

    #[test]
    fn cmovcc_moves_only_when_its_condition_is_true() {
        let mut true_state = CpuState::new();
        assert!(true_state.set_register(Register::EAX, 1));
        assert!(true_state.set_register(Register::ECX, 42));
        true_state.zero = true;
        true_state.carry = false;
        true_state.sign = true;
        true_state.overflow = true;
        true_state.parity = true;
        // cmove eax,ecx ; ret
        let moved = execute_x86_64(&[0x0F, 0x44, 0xC1, 0xC3], true_state, 4).unwrap();
        assert_eq!(moved.register(Register::RAX), Some(42));
        assert!(moved.zero && moved.sign && moved.overflow && moved.parity);
        assert!(!moved.carry);

        let mut false_state = CpuState::new();
        assert!(false_state.set_register(Register::EAX, 7));
        assert!(false_state.set_register(Register::ECX, 42));
        false_state.zero = true;
        // cmovne eax,ecx must leave EAX unchanged because ZF=1.
        let unchanged =
            execute_x86_64(&[0x0F, 0x45, 0xC1, 0xC3], false_state, 4).unwrap();
        assert_eq!(unchanged.register(Register::RAX), Some(7));
    }

    #[test]
    fn setcc_writes_one_byte_register_and_memory_destinations() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, 0x1122_3344_5566_7788));
        assert!(state.set_register(Register::RBX, 0x2D01));
        assert!(state.write_memory(0x2D01, &[0x77]));
        state.zero = true;
        state.carry = false;
        state.sign = true;
        state.overflow = true;
        state.parity = true;

        // sete al ; setne byte ptr [rbx] ; ret
        let result = execute_x86_64(
            &[0x0F, 0x94, 0xC0, 0x0F, 0x95, 0x03, 0xC3],
            state,
            8,
        )
        .unwrap();
        assert_eq!(result.register(Register::RAX), Some(0x1122_3344_5566_7701));
        assert_eq!(result.memory()[0x2D01], 0);
        assert!(result.zero && result.sign && result.overflow && result.parity);
        assert!(!result.carry);
    }

    #[test]
    fn adc_and_sbb_register_forms_include_carry_and_borrow_inputs() {
        // adc al,0 with AL=0xFF and CF=1 wraps to zero and generates CF.
        let mut adc_state = CpuState::new();
        assert!(adc_state.set_register(Register::AL, 0xFF));
        adc_state.carry = true;
        let adc = execute_x86_64(&[0x14, 0x00, 0xC3], adc_state, 4).unwrap();
        assert_eq!(adc.register(Register::AL), Some(0));
        assert!(adc.carry);
        assert!(adc.zero);
        assert!(!adc.overflow);

        // adc eax,0 with EAX=INT32_MAX and CF=1 overflows signed 32-bit.
        let mut adc_overflow_state = CpuState::new();
        assert!(adc_overflow_state.set_register(Register::EAX, 0x7FFF_FFFF));
        adc_overflow_state.carry = true;
        let adc_overflow =
            execute_x86_64(&[0x83, 0xD0, 0x00, 0xC3], adc_overflow_state, 4).unwrap();
        assert_eq!(adc_overflow.register(Register::EAX), Some(0x8000_0000));
        assert!(adc_overflow.overflow);
        assert!(adc_overflow.sign);
        assert!(!adc_overflow.carry);

        // sbb eax,0 with EAX=0 and CF=1 yields 0xFFFFFFFF and a borrow.
        let mut sbb_state = CpuState::new();
        assert!(sbb_state.set_register(Register::EAX, 0));
        sbb_state.carry = true;
        let sbb = execute_x86_64(&[0x83, 0xD8, 0x00, 0xC3], sbb_state, 4).unwrap();
        assert_eq!(sbb.register(Register::EAX), Some(0xFFFF_FFFF));
        assert!(sbb.carry && sbb.sign);
        assert!(!sbb.overflow);
    }

    #[test]
    fn adc_and_sbb_memory_forms_write_back_carry_arithmetic() {
        // adc byte ptr [rbx],al with 0xFF + 0 + CF => 0x00.
        let mut adc_state = CpuState::new();
        assert!(adc_state.set_register(Register::RBX, 0x2B01));
        assert!(adc_state.set_register(Register::AL, 0));
        assert!(adc_state.write_memory(0x2B01, &[0xFF]));
        adc_state.carry = true;
        let adc = execute_x86_64(&[0x10, 0x03, 0xC3], adc_state, 4).unwrap();
        assert_eq!(adc.memory()[0x2B01], 0);
        assert!(adc.carry && adc.zero);

        // sbb qword ptr [rbx],rax with zero operands and CF=1 yields -1.
        let mut sbb_state = CpuState::new();
        assert!(sbb_state.set_register(Register::RBX, 0x2C01));
        assert!(sbb_state.set_register(Register::RAX, 0));
        assert!(sbb_state.write_memory(0x2C01, &[0; 8]));
        sbb_state.carry = true;
        let sbb = execute_x86_64(&[0x48, 0x19, 0x03, 0xC3], sbb_state, 4).unwrap();
        assert_eq!(&sbb.memory()[0x2C01..0x2C09], &[0xFF; 8]);
        assert!(sbb.carry && sbb.sign);
    }

    #[test]
    fn unsigned_and_signed_division_update_the_architectural_register_pairs() {
        // div rcx: RDX:RAX = 100 / 7 => quotient 14, remainder 2.
        let mut unsigned_state = CpuState::new();
        assert!(unsigned_state.set_register(Register::RAX, 100));
        assert!(unsigned_state.set_register(Register::RDX, 0));
        assert!(unsigned_state.set_register(Register::RCX, 7));
        let unsigned =
            execute_x86_64(&[0x48, 0xF7, 0xF1, 0xC3], unsigned_state, 4).unwrap();
        assert_eq!(unsigned.rax(), 14);
        assert_eq!(unsigned.register(Register::RDX), Some(2));

        // idiv rcx: sign-extended -100 / 7 => quotient -14, remainder -2.
        let mut signed_state = CpuState::new();
        assert!(signed_state.set_register(Register::RAX, (-100_i64) as u64));
        assert!(signed_state.set_register(Register::RDX, u64::MAX));
        assert!(signed_state.set_register(Register::RCX, 7));
        let signed = execute_x86_64(&[0x48, 0xF7, 0xF9, 0xC3], signed_state, 4).unwrap();
        assert_eq!(signed.rax(), (-14_i64) as u64);
        assert_eq!(signed.register(Register::RDX), Some((-2_i64) as u64));

        // div bl uses AX as its 16-bit dividend and returns AL/AH.
        let mut byte_state = CpuState::new();
        assert!(byte_state.set_register(Register::RAX, 0x1122_3344_5566_01F4));
        assert!(byte_state.set_register(Register::BL, 7));
        let byte = execute_x86_64(&[0xF6, 0xF3, 0xC3], byte_state, 4).unwrap();
        assert_eq!(byte.rax(), 0x1122_3344_5566_0347);
    }

    #[test]
    fn division_accepts_bounded_memory_sources() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::EAX, 100));
        assert!(state.set_register(Register::EDX, 0));
        assert!(state.set_register(Register::RBX, 0x2A01));
        assert!(state.write_memory(0x2A01, &7_u32.to_le_bytes()));
        // div dword ptr [rbx] ; ret
        let result = execute_x86_64(&[0xF7, 0x33, 0xC3], state, 4).unwrap();
        assert_eq!(result.register(Register::EAX), Some(14));
        assert_eq!(result.register(Register::EDX), Some(2));
    }

    #[test]
    fn division_reports_zero_divisors_and_unsigned_or_signed_quotient_overflow() {
        let mut zero_state = CpuState::new();
        assert!(zero_state.set_register(Register::RCX, 0));
        assert_eq!(
            execute_x86_64(&[0x48, 0xF7, 0xF1, 0xC3], zero_state, 4),
            Err(CpuError::DivideByZero { ip: 0 })
        );

        // Unsigned 8-bit dividend 256 / 1 does not fit in AL.
        let mut unsigned_overflow = CpuState::new();
        assert!(unsigned_overflow.set_register(Register::AX, 0x0100));
        assert!(unsigned_overflow.set_register(Register::BL, 1));
        assert!(matches!(
            execute_x86_64(&[0xF6, 0xF3, 0xC3], unsigned_overflow, 4),
            Err(CpuError::DivideOverflow { ip: 0 })
        ));

        // Signed 16-bit dividend -32768 / -1 does not fit in signed AL.
        let mut signed_overflow = CpuState::new();
        assert!(signed_overflow.set_register(Register::AX, 0x8000));
        assert!(signed_overflow.set_register(Register::BL, 0xFF));
        assert!(matches!(
            execute_x86_64(&[0xF6, 0xFB, 0xC3], signed_overflow, 4),
            Err(CpuError::DivideOverflow { ip: 0 })
        ));
    }

    #[test]
    fn one_operand_mul_writes_unsigned_products_to_accumulator_pairs() {
        let mut byte_state = CpuState::new();
        assert!(byte_state.set_register(Register::AL, 0x10));
        assert!(byte_state.set_register(Register::BL, 0x10));
        // mul bl => AX=0x0100, with a nonzero high byte.
        let byte = execute_x86_64(&[0xF6, 0xE3, 0xC3], byte_state, 4).unwrap();
        assert_eq!(byte.register(Register::AX), Some(0x0100));
        assert!(byte.carry && byte.overflow);

        let mut dword_state = CpuState::new();
        assert!(dword_state.set_register(Register::EAX, 0xFFFF_FFFF));
        assert!(dword_state.set_register(Register::EBX, 2));
        // mul ebx => EDX:EAX=1:0xFFFFFFFE.
        let dword = execute_x86_64(&[0xF7, 0xE3, 0xC3], dword_state, 4).unwrap();
        assert_eq!(dword.register(Register::RAX), Some(0xFFFF_FFFE));
        assert_eq!(dword.register(Register::RDX), Some(1));
        assert!(dword.carry && dword.overflow);
    }

    #[test]
    fn one_operand_imul_handles_signed_products_and_overflow_flags() {
        let mut qword_state = CpuState::new();
        assert!(qword_state.set_register(Register::RAX, (-5_i64) as u64));
        assert!(qword_state.set_register(Register::RCX, 6));
        qword_state.zero = true;
        qword_state.sign = true;
        qword_state.parity = true;
        // imul rcx => RDX:RAX=-30, fits signed 64-bit; high half is sign extension.
        let qword = execute_x86_64(&[0x48, 0xF7, 0xE9, 0xC3], qword_state, 4).unwrap();
        assert_eq!(qword.rax(), (-30_i64) as u64);
        assert_eq!(qword.register(Register::RDX), Some(u64::MAX));
        assert!(!qword.carry && !qword.overflow);
        assert!(qword.zero && qword.sign && qword.parity);

        let mut byte_state = CpuState::new();
        assert!(byte_state.set_register(Register::AL, 0x80));
        assert!(byte_state.set_register(Register::BL, 0xFF));
        // imul bl => signed -128 * -1 = 128, which overflows signed byte.
        let byte = execute_x86_64(&[0xF6, 0xEB, 0xC3], byte_state, 4).unwrap();
        assert_eq!(byte.register(Register::AX), Some(0x0080));
        assert!(byte.carry && byte.overflow);
    }

    #[test]
    fn one_operand_multiply_accepts_bounded_memory_sources() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::EAX, 7));
        assert!(state.set_register(Register::RBX, 0x3501));
        assert!(state.write_memory(0x3501, &6_u32.to_le_bytes()));
        // mul dword ptr [rbx] => EDX:EAX=0:42.
        let result = execute_x86_64(&[0xF7, 0x23, 0xC3], state, 4).unwrap();
        assert_eq!(result.register(Register::RAX), Some(42));
        assert_eq!(result.register(Register::RDX), Some(0));
        assert!(!result.carry && !result.overflow);
    }

    #[test]
    fn imul_two_and_three_operand_forms_compute_signed_products_and_overflow() {
        // imul eax,ebx: (-2) * 3 = -6, with no signed overflow.
        let mut two_state = CpuState::new();
        assert!(two_state.set_register(Register::EAX, 0xFFFF_FFFE));
        assert!(two_state.set_register(Register::EBX, 3));
        two_state.zero = true;
        two_state.sign = true;
        two_state.parity = true;
        let two = execute_x86_64(&[0x0F, 0xAF, 0xC3, 0xC3], two_state, 4).unwrap();
        assert_eq!(two.register(Register::RAX), Some(0xFFFF_FFFA));
        assert!(!two.carry && !two.overflow);
        // SF/ZF/PF are undefined by x86 for IMUL; this interpreter leaves
        // those tracked values unchanged rather than fabricating them.
        assert!(two.zero && two.sign && two.parity);

        // imul eax,eax,2: 0x40000000 * 2 truncates to 0x80000000,
        // which cannot be represented as a signed 32-bit product.
        let mut immediate_state = CpuState::new();
        assert!(immediate_state.set_register(Register::EAX, 0x4000_0000));
        let immediate =
            execute_x86_64(&[0x6B, 0xC0, 0x02, 0xC3], immediate_state, 4).unwrap();
        assert_eq!(immediate.register(Register::RAX), Some(0x8000_0000));
        assert!(immediate.carry && immediate.overflow);
    }

    #[test]
    fn imul_supports_memory_sources_and_preserves_two_operand_semantics() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, u64::MAX - 1));
        assert!(state.set_register(Register::RBX, 0x2801));
        assert!(state.write_memory(0x2801, &3_u64.to_le_bytes()));
        // imul rax,qword ptr [rbx] ; ret
        let result = execute_x86_64(&[0x48, 0x0F, 0xAF, 0x03, 0xC3], state, 4).unwrap();
        assert_eq!(result.rax(), u64::MAX - 5);
        assert!(!result.carry && !result.overflow);

    }

    #[test]
    fn register_shifts_support_immediate_cl_counts_and_zero_count() {
        // shl eax,1: the sign bit is shifted out and the result becomes 2.
        let mut shl_state = CpuState::new();
        assert!(shl_state.set_register(Register::EAX, 0x8000_0001));
        let shl = execute_x86_64(&[0xD1, 0xE0, 0xC3], shl_state, 4).unwrap();
        assert_eq!(shl.register(Register::RAX), Some(2));
        assert!(shl.carry);
        assert!(shl.overflow);
        assert!(!shl.sign);

        // shr eax,cl with CL=1 moves the original sign bit into CF.
        let mut shr_state = CpuState::new();
        assert!(shr_state.set_register(Register::EAX, 0x8000_0000));
        assert!(shr_state.set_register(Register::CL, 1));
        let shr = execute_x86_64(&[0xD3, 0xE8, 0xC3], shr_state, 4).unwrap();
        assert_eq!(shr.register(Register::EAX), Some(0x4000_0000));
        assert!(!shr.carry);
        assert!(shr.overflow);
        assert!(!shr.sign);

        // sar al,1 sign-fills the high bit.
        let mut sar_state = CpuState::new();
        assert!(sar_state.set_register(Register::AL, 0x80));
        let sar = execute_x86_64(&[0xC0, 0xF8, 0x01, 0xC3], sar_state, 4).unwrap();
        assert_eq!(sar.register(Register::AL), Some(0xC0));
        assert!(sar.sign);
        assert!(!sar.carry);
        assert!(!sar.overflow);

        // A zero shift count leaves destination and every tracked flag intact.
        let mut zero_state = CpuState::new();
        assert!(zero_state.set_register(Register::EAX, 0x1234_5678));
        assert!(zero_state.set_register(Register::CL, 0));
        zero_state.zero = true;
        zero_state.carry = true;
        zero_state.sign = true;
        zero_state.overflow = true;
        zero_state.parity = true;
        let zero = execute_x86_64(&[0xD3, 0xE0, 0xC3], zero_state, 4).unwrap();
        assert_eq!(zero.register(Register::RAX), Some(0x1234_5678));
        assert!(zero.zero && zero.carry && zero.sign && zero.overflow && zero.parity);
    }

    #[test]
    fn shifts_support_bounded_guest_memory_and_width_edge_counts() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x2701));
        assert!(state.write_memory(0x2701, &0x4000_0000_u32.to_le_bytes()));
        // shl dword ptr [rbx],1 ; ret
        let result = execute_x86_64(&[0xC1, 0x23, 0x01, 0xC3], state, 4).unwrap();
        assert_eq!(
            &result.memory()[0x2701..0x2705],
            &0x8000_0000_u32.to_le_bytes()
        );
        assert!(result.sign);
        assert!(result.overflow);
        assert!(!result.carry);

        // A byte shift by exactly its width yields zero; CF receives bit 0.
        let mut byte_state = CpuState::new();
        assert!(byte_state.set_register(Register::AL, 0x81));
        let byte = execute_x86_64(&[0xC0, 0xE0, 0x08, 0xC3], byte_state, 4).unwrap();
        assert_eq!(byte.register(Register::AL), Some(0));
        assert!(byte.carry && byte.zero);

        // Counts greater than the operand width produce the defined result;
        // the undefined CF value is normalized to false by this interpreter.
        let mut wide_count_state = CpuState::new();
        assert!(wide_count_state.set_register(Register::AL, 0x81));
        let wide_count =
            execute_x86_64(&[0xC0, 0xE8, 0x09, 0xC3], wide_count_state, 4).unwrap();
        assert_eq!(wide_count.register(Register::AL), Some(0));
        assert!(!wide_count.carry && wide_count.zero);

        // SAR by a count larger than the width fills from the sign bit.
        let mut sar_state = CpuState::new();
        assert!(sar_state.set_register(Register::AL, 0x81));
        let sar = execute_x86_64(&[0xC0, 0xF8, 0x09, 0xC3], sar_state, 4).unwrap();
        assert_eq!(sar.register(Register::AL), Some(0xFF));
        assert!(sar.carry && sar.sign);
    }

    #[test]
    fn cmpxchg_register_form_writes_source_on_match_and_accumulator_on_mismatch() {
        let mut success_state = CpuState::new();
        assert!(success_state.set_register(Register::EAX, 5));
        assert!(success_state.set_register(Register::EBX, 5));
        assert!(success_state.set_register(Register::ECX, 9));
        // cmpxchg ebx,ecx — EAX matches EBX, so EBX receives ECX.
        let success =
            execute_x86_64(&[0x0F, 0xB1, 0xCB, 0xC3], success_state, 4).unwrap();
        assert_eq!(success.register(Register::RBX), Some(9));
        assert_eq!(success.register(Register::RAX), Some(5));
        assert!(success.zero);
        assert!(!success.carry);

        let mut failure_state = CpuState::new();
        assert!(failure_state.set_register(Register::EAX, 3));
        assert!(failure_state.set_register(Register::EBX, 5));
        assert!(failure_state.set_register(Register::ECX, 9));
        // On mismatch, EBX stays unchanged and EAX receives its old value.
        let failure =
            execute_x86_64(&[0x0F, 0xB1, 0xCB, 0xC3], failure_state, 4).unwrap();
        assert_eq!(failure.register(Register::RBX), Some(5));
        assert_eq!(failure.register(Register::RAX), Some(5));
        assert!(!failure.zero);
        assert!(failure.carry && failure.sign);
    }

    #[test]
    fn cmpxchg_memory_form_writes_source_or_returns_old_memory_value() {
        let mut success_state = CpuState::new();
        assert!(success_state.set_register(Register::RBX, 0x3301));
        assert!(success_state.set_register(Register::EAX, 0x1234));
        assert!(success_state.set_register(Register::ECX, 0xAABB_CCDD));
        assert!(success_state.write_memory(0x3301, &0x1234_u32.to_le_bytes()));
        // cmpxchg dword ptr [rbx],ecx
        let success =
            execute_x86_64(&[0x0F, 0xB1, 0x0B, 0xC3], success_state, 4).unwrap();
        assert_eq!(
            &success.memory()[0x3301..0x3305],
            &0xAABB_CCDD_u32.to_le_bytes()
        );
        assert_eq!(success.register(Register::RAX), Some(0x1234));
        assert!(success.zero);

        let mut failure_state = CpuState::new();
        assert!(failure_state.set_register(Register::RBX, 0x3401));
        assert!(failure_state.set_register(Register::EAX, 4));
        assert!(failure_state.set_register(Register::ECX, 11));
        assert!(failure_state.write_memory(0x3401, &9_u32.to_le_bytes()));
        let failure =
            execute_x86_64(&[0x0F, 0xB1, 0x0B, 0xC3], failure_state, 4).unwrap();
        assert_eq!(&failure.memory()[0x3401..0x3405], &9_u32.to_le_bytes());
        assert_eq!(failure.register(Register::RAX), Some(9));
        assert!(!failure.zero);
        assert!(failure.carry);
    }

    #[test]
    fn xadd_register_form_returns_old_destination_and_updates_add_flags() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::EAX, 7));
        assert!(state.set_register(Register::ECX, 5));
        // xadd eax,ecx => EAX=12, ECX=7.
        let result = execute_x86_64(&[0x0F, 0xC1, 0xC8, 0xC3], state, 4).unwrap();
        assert_eq!(result.register(Register::RAX), Some(12));
        assert_eq!(result.register(Register::RCX), Some(7));
        assert!(!result.zero && !result.carry && !result.overflow && !result.sign);
    }

    #[test]
    fn xadd_memory_form_supports_dword_overflow_and_byte_wraparound() {
        let mut dword_state = CpuState::new();
        assert!(dword_state.set_register(Register::RBX, 0x2F01));
        assert!(dword_state.set_register(Register::EAX, 1));
        assert!(dword_state.write_memory(0x2F01, &0x7FFF_FFFF_u32.to_le_bytes()));
        // xadd dword ptr [rbx],eax
        let dword = execute_x86_64(&[0x0F, 0xC1, 0x03, 0xC3], dword_state, 4).unwrap();
        assert_eq!(
            &dword.memory()[0x2F01..0x2F05],
            &0x8000_0000_u32.to_le_bytes()
        );
        assert_eq!(dword.register(Register::RAX), Some(0x7FFF_FFFF));
        assert!(dword.sign && dword.overflow);
        assert!(!dword.carry);

        let mut byte_state = CpuState::new();
        assert!(byte_state.set_register(Register::RBX, 0x3001));
        assert!(byte_state.set_register(Register::AL, 1));
        assert!(byte_state.write_memory(0x3001, &[0xFF]));
        // xadd byte ptr [rbx],al => memory=0, AL=0xFF.
        let byte = execute_x86_64(&[0x0F, 0xC0, 0x03, 0xC3], byte_state, 4).unwrap();
        assert_eq!(byte.memory()[0x3001], 0);
        assert_eq!(byte.register(Register::AL), Some(0xFF));
        assert!(byte.zero && byte.carry);
        assert!(!byte.overflow);
    }

    #[test]
    fn xchg_register_operands_apply_width_alias_semantics_and_preserve_flags() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RAX, 0x1122_3344_5566_7788));
        assert!(state.set_register(Register::RCX, 0xAABB_CCDD_EEFF_0011));
        state.zero = true;
        state.carry = true;
        state.sign = true;
        state.overflow = true;
        state.parity = true;

        // xchg eax,ecx — both 32-bit writes zero-extend their parent registers.
        let result = execute_x86_64(&[0x87, 0xC8, 0xC3], state, 4).unwrap();
        assert_eq!(result.register(Register::RAX), Some(0xEEFF_0011));
        assert_eq!(result.register(Register::RCX), Some(0x5566_7788));
        assert!(result.zero && result.carry && result.sign && result.overflow && result.parity);
    }

    #[test]
    fn xchg_memory_and_register_exchanges_values_without_changing_flags() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x2601));
        assert!(state.set_register(Register::EDX, 0xAABB_CCDD));
        assert!(state.write_memory(0x2601, &0x1234_5678_u32.to_le_bytes()));
        state.zero = true;
        state.carry = true;
        state.sign = false;
        state.overflow = true;
        state.parity = false;

        // xchg dword ptr [rbx],edx ; ret
        let result = execute_x86_64(&[0x87, 0x13, 0xC3], state, 4).unwrap();
        assert_eq!(
            &result.memory()[0x2601..0x2605],
            &0xAABB_CCDD_u32.to_le_bytes()
        );
        assert_eq!(result.register(Register::RDX), Some(0x1234_5678));
        assert!(result.zero && result.carry && result.overflow);
        assert!(!result.sign);
        assert!(!result.parity);
    }

    #[test]
    fn unary_register_operations_follow_width_and_flag_preservation_rules() {
        // INC EAX wraps the signed maximum to the signed minimum while
        // preserving the incoming carry flag.
        let mut inc_state = CpuState::new();
        assert!(inc_state.set_register(Register::EAX, 0x7FFF_FFFF));
        inc_state.carry = true;
        let inc = execute_x86_64(&[0xFF, 0xC0, 0xC3], inc_state, 4).unwrap();
        assert_eq!(inc.register(Register::RAX), Some(0x8000_0000));
        assert!(inc.sign);
        assert!(inc.overflow);
        assert!(inc.carry);

        // DEC AX also preserves the high 48 bits and CF.
        let mut dec_state = CpuState::new();
        assert!(dec_state.set_register(Register::RAX, 0x1122_3344_5566_8000));
        dec_state.carry = true;
        let dec = execute_x86_64(&[0x66, 0xFF, 0xC8, 0xC3], dec_state, 4).unwrap();
        assert_eq!(dec.rax(), 0x1122_3344_5566_7FFF);
        assert!(dec.overflow);
        assert!(dec.carry);

        // NEG of the most-negative signed byte keeps 0x80 and sets CF/OF.
        let mut neg_state = CpuState::new();
        assert!(neg_state.set_register(Register::AL, 0x80));
        let neg = execute_x86_64(&[0xF6, 0xD8, 0xC3], neg_state, 4).unwrap();
        assert_eq!(neg.register(Register::AL), Some(0x80));
        assert!(neg.carry);
        assert!(neg.overflow);
        assert!(neg.sign);

        // NOT changes only the selected byte and leaves all arithmetic flags.
        let mut not_state = CpuState::new();
        assert!(not_state.set_register(Register::R8, 0x1234_5678));
        not_state.zero = true;
        not_state.carry = true;
        not_state.sign = false;
        not_state.overflow = true;
        not_state.parity = true;
        let not = execute_x86_64(&[0x41, 0xF6, 0xD0, 0xC3], not_state, 4).unwrap();
        assert_eq!(not.register(Register::R8), Some(0x1234_5687));
        assert!(not.zero && not.carry && not.overflow && not.parity);
        assert!(!not.sign);
    }

    #[test]
    fn unary_memory_operations_use_bounded_guest_memory() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x2401));
        assert!(state.write_memory(0x2401, &0x7FFF_FFFF_u32.to_le_bytes()));
        state.carry = true;

        // inc dword ptr [rbx] ; ret
        let inc = execute_x86_64(&[0xFF, 0x03, 0xC3], state, 4).unwrap();
        assert_eq!(
            &inc.memory()[0x2401..0x2405],
            &0x8000_0000_u32.to_le_bytes()
        );
        assert!(inc.carry);
        assert!(inc.overflow);
        assert!(inc.sign);

        let mut neg_state = CpuState::new();
        assert!(neg_state.set_register(Register::RBX, 0x2501));
        assert!(neg_state.write_memory(0x2501, &0x8000_0000_0000_0000_u64.to_le_bytes()));
        // neg qword ptr [rbx] ; ret
        let neg = execute_x86_64(&[0x48, 0xF7, 0x1B, 0xC3], neg_state, 4).unwrap();
        assert_eq!(
            &neg.memory()[0x2501..0x2509],
            &0x8000_0000_0000_0000_u64.to_le_bytes()
        );
        assert!(neg.carry);
        assert!(neg.overflow);
        assert!(neg.sign);
    }

    #[test]
    fn scalar_guest_memory_mov_supports_all_gpr_widths_at_unaligned_addresses() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x1001));
        assert!(state.set_register(Register::RAX, 0x1122_3344_5566_7788));
        assert!(state.set_register(Register::RCX, 0xAAAA_BBBB_CCCC_BEEF));
        assert!(state.set_register(Register::RDX, 0xA1B2_C3D4));
        assert!(state.set_register(Register::R9, 0x9999_8888_7777_6666));
        assert!(state.set_register(Register::RDI, u64::MAX));
        assert!(state.write_memory(0x1001, &[0; 24]));

        // Store AL/CX/EDX/RAX at increasing byte offsets, then load the same
        // widths into R8B/R9W/EDI/R10 using deliberately unaligned addresses.
        let code = [
            0x88, 0x03,
            0x66, 0x89, 0x4B, 0x02,
            0x89, 0x53, 0x04,
            0x48, 0x89, 0x43, 0x08,
            0x44, 0x8A, 0x03,
            0x66, 0x44, 0x8B, 0x4B, 0x02,
            0x8B, 0x7B, 0x04,
            0x4C, 0x8B, 0x53, 0x08,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 20).unwrap();

        assert_eq!(result.memory()[0x1001], 0x88);
        assert_eq!(&result.memory()[0x1003..0x1005], &[0xEF, 0xBE]);
        assert_eq!(&result.memory()[0x1005..0x1009], &[0xD4, 0xC3, 0xB2, 0xA1]);
        assert_eq!(
            &result.memory()[0x1009..0x1011],
            &[0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]
        );

        assert_eq!(result.register(Register::R8), Some(0x88));
        assert_eq!(result.register(Register::R9), Some(0x9999_8888_7777_BEEF));
        assert_eq!(result.register(Register::RDI), Some(0xA1B2_C3D4));
        assert_eq!(result.register(Register::R10), Some(0x1122_3344_5566_7788));
    }

    #[test]
    fn movzx_movsx_and_movsxd_handle_memory_and_register_sources() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x3001));
        assert!(state.set_register(Register::RCX, 0x1122_3344_5566_80FF));
        assert!(state.set_register(Register::R9D, 0x8000_0001));
        assert!(state.write_memory(0x3001, &[0x80, 0xFF, 0x80, 0xFF]));

        // movzx eax,byte [rbx] ; movsx rcx,byte [rbx+1]
        // movsx edx,word [rbx+2] ; movzx r10,word [rbx+2]
        // movzx eax,cl ; movsx rax,cl ; movsxd r8,r9d ; ret
        let code = [
            0x0F, 0xB6, 0x03,
            0x48, 0x0F, 0xBE, 0x4B, 0x01,
            0x0F, 0xBF, 0x53, 0x02,
            0x4C, 0x0F, 0xB7, 0x53, 0x02,
            0x0F, 0xB6, 0xC1,
            0x48, 0x0F, 0xBE, 0xC1,
            0x4D, 0x63, 0xC1,
            0xC3,
        ];
        let result = execute_x86_64(&code, state, 20).unwrap();
        assert_eq!(result.register(Register::RDX), Some(0x0000_0000_FFFF_FF80));
        assert_eq!(result.register(Register::R10), Some(0xFF80));
        assert_eq!(result.register(Register::RAX), Some(u64::MAX));
        assert_eq!(result.register(Register::R8), Some(0xFFFF_FFFF_8000_0001));
    }

    #[test]
    fn partial_width_guest_memory_access_checks_the_complete_range() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, (DEFAULT_MEMORY_SIZE - 3) as u64));
        assert!(state.set_register(Register::EAX, 0x1234_5678));
        // mov dword ptr [rbx],eax ; ret — only three bytes remain.
        let code = [0x89, 0x03, 0xC3];
        assert!(matches!(
            execute_x86_64(&code, state, 4),
            Err(CpuError::MemoryOutOfBounds { address, size: 4, .. })
                if address == (DEFAULT_MEMORY_SIZE - 3) as u64
        ));
    }

    #[test]
    fn mov_eax_and_r8d_zero_extend_to_their_full_registers() {
        // mov rax,-1 ; mov eax,0x12345678 ; mov r8d,0xAABBCCDD ; ret
        let code = [
            0x48, 0xB8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
            0xB8, 0x78, 0x56, 0x34, 0x12,
            0x41, 0xB8, 0xDD, 0xCC, 0xBB, 0xAA,
            0xC3,
        ];
        let result = execute_x86_64(&code, CpuState::new(), 12).unwrap();
        assert_eq!(result.register(Register::RAX), Some(0x1234_5678));
        assert_eq!(result.register(Register::R8), Some(0xAABB_CCDD));
    }

    #[test]
    fn byte_arithmetic_updates_width_specific_flags_and_preserves_upper_bits() {
        // mov rax,0x1122334455667700 ; mov al,0x7F ; add al,1 ; ret
        let code = [
            0x48, 0xB8, 0x00, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
            0xB0, 0x7F,
            0x04, 0x01,
            0xC3,
        ];
        let result = execute_x86_64(&code, CpuState::new(), 12).unwrap();
        assert_eq!(result.rax(), 0x1122_3344_5566_7780);
        assert!(result.sign);
        assert!(result.overflow);
        assert!(!result.carry);
        assert!(!result.zero);
    }

    #[test]
    fn dword_arithmetic_uses_32bit_overflow_and_zero_extends_result() {
        // mov eax,0x7FFFFFFF ; add eax,1 ; ret
        let code = [
            0xB8, 0xFF, 0xFF, 0xFF, 0x7F,
            0x83, 0xC0, 0x01,
            0xC3,
        ];
        let result = execute_x86_64(&code, CpuState::new(), 8).unwrap();
        assert_eq!(result.register(Register::RAX), Some(0x8000_0000));
        assert!(result.sign);
        assert!(result.overflow);
        assert!(!result.carry);
    }

    #[test]
    fn word_logic_uses_word_width_and_preserves_upper_register_bits() {
        // mov rax,0x112233445566FFFF ; and ax,0x0F0F ; ret
        let code = [
            0x48, 0xB8, 0xFF, 0xFF, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
            0x66, 0x25, 0x0F, 0x0F,
            0xC3,
        ];
        let result = execute_x86_64(&code, CpuState::new(), 8).unwrap();
        assert_eq!(result.rax(), 0x1122_3344_5566_0F0F);
        assert!(!result.zero);
        assert!(!result.sign);
        assert!(!result.carry);
        assert!(!result.overflow);
    }

    #[test]
    fn pinsrw_accepts_r32_and_m16_sources_and_pextrw_zero_extends_r32() {
        let mut register_state = CpuState::new();
        assert!(register_state.set_register(Register::RCX, 0xAABB_CCDD));
        assert!(register_state.set_xmm_register(Register::XMM0, [0x11; 16]));
        // pinsrw xmm0,ecx,2 ; pextrw ecx,xmm0,2 ; ret
        let register_result = execute_x86_64(
            &[0x66, 0x0F, 0xC4, 0xC1, 0x02, 0x66, 0x0F, 0xC5, 0xC8, 0x02, 0xC3],
            register_state,
            6,
        )
        .unwrap();
        let mut expected = [0x11; 16];
        expected[4..6].copy_from_slice(&0xCCDD_u16.to_le_bytes());
        assert_eq!(register_result.xmm_register(Register::XMM0), Some(expected));
        assert_eq!(register_result.register(Register::RCX), Some(0xCCDD));

        let mut memory_state = CpuState::new();
        assert!(memory_state.set_register(Register::RBX, 0x4601));
        assert!(memory_state.write_memory(0x4601, &0xBEEF_u16.to_le_bytes()));
        // pinsrw xmm1,word ptr [rbx],3
        let memory_result =
            execute_x86_64(&[0x66, 0x0F, 0xC4, 0x0B, 0x03, 0xC3], memory_state, 4).unwrap();
        let mut expected_memory = [0; 16];
        expected_memory[6..8].copy_from_slice(&0xBEEF_u16.to_le_bytes());
        assert_eq!(memory_result.xmm_register(Register::XMM1), Some(expected_memory));
    }

    #[test]
    fn sse2_packed_single_precision_arithmetic_and_unary_operations() {
        let lhs = [1.5_f32, -2.0, 9.0, 16.0];
        let rhs = [2.0_f32, 4.0, 3.0, -4.0];
        let cases: [(&[u8], [f32; 4]); 4] = [
            (&[0x0F, 0x58, 0xC1, 0xC3], [3.5, 2.0, 12.0, 12.0]),
            (&[0x0F, 0x5C, 0xC1, 0xC3], [-0.5, -6.0, 6.0, 20.0]),
            (&[0x0F, 0x59, 0xC1, 0xC3], [3.0, -8.0, 27.0, -64.0]),
            (&[0x0F, 0x5E, 0xC1, 0xC3], [0.75, -0.5, 3.0, -4.0]),
        ];
        for (code, expected) in cases {
            let mut state = CpuState::new();
            let lhs_bytes: [u8; 16] = lhs
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            let rhs_bytes: [u8; 16] = rhs
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            assert!(state.set_xmm_register(Register::XMM0, lhs_bytes));
            assert!(state.set_xmm_register(Register::XMM1, rhs_bytes));
            let result = execute_x86_64(code, state, 4).unwrap();
            let output = result.xmm_register(Register::XMM0).unwrap();
            for lane in 0..4 {
                let actual = f32::from_le_bytes(output[lane * 4..lane * 4 + 4].try_into().unwrap());
                assert_eq!(actual, expected[lane]);
            }
        }

        let sqrt_source = [4.0_f32, 9.0, 16.0, 25.0];
        let mut sqrt_state = CpuState::new();
        let bytes: [u8; 16] = sqrt_source
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(sqrt_state.set_xmm_register(Register::XMM1, bytes));
        // sqrtps xmm0,xmm1
        let sqrt =
            execute_x86_64(&[0x0F, 0x51, 0xC1, 0xC3], sqrt_state, 4).unwrap();
        let output = sqrt.xmm_register(Register::XMM0).unwrap();
        let expected = [2.0_f32, 3.0, 4.0, 5.0];
        for lane in 0..4 {
            let actual = f32::from_le_bytes(output[lane * 4..lane * 4 + 4].try_into().unwrap());
            assert_eq!(actual, expected[lane]);
        }
    }

    #[test]
    fn sse2_scalar_single_precision_ops_preserve_upper_xmm_bytes_and_read_memory() {
        let mut state = CpuState::new();
        assert!(state.set_register(Register::RBX, 0x4701));
        assert!(state.write_memory(0x4701, &2.5_f32.to_le_bytes()));
        let original_upper = [0xA5_u8; 12];
        let mut initial = [0_u8; 16];
        initial[..4].copy_from_slice(&1.0_f32.to_le_bytes());
        initial[4..].copy_from_slice(&original_upper);
        assert!(state.set_xmm_register(Register::XMM0, initial));
        // addss xmm0,dword ptr [rbx] ; ret
        let result = execute_x86_64(&[0xF3, 0x0F, 0x58, 0x03, 0xC3], state, 4).unwrap();
        let output = result.xmm_register(Register::XMM0).unwrap();
        assert_eq!(f32::from_le_bytes(output[..4].try_into().unwrap()), 3.5);
        assert_eq!(&output[4..], &original_upper);

        let mut min_state = CpuState::new();
        let mut lhs = [0_u8; 16];
        lhs[..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(min_state.set_xmm_register(Register::XMM0, lhs));
        let mut rhs = [0_u8; 16];
        rhs[..4].copy_from_slice(&4.0_f32.to_le_bytes());
        assert!(min_state.set_xmm_register(Register::XMM1, rhs));
        // minss xmm0,xmm1 selects the source when either operand is NaN.
        let min = execute_x86_64(&[0xF3, 0x0F, 0x5D, 0xC1, 0xC3], min_state, 4).unwrap();
        assert_eq!(
            f32::from_le_bytes(min.xmm_register(Register::XMM0).unwrap()[..4].try_into().unwrap()),
            4.0
        );
    }

    struct ReturnConstantOnAddress {
        address: u64,
        value: u64,
        calls: usize,
    }

    impl GuestCallHandler for ReturnConstantOnAddress {
        fn handle_guest_call(
            &mut self,
            target: u64,
            state: &mut CpuState,
        ) -> Result<bool, CpuError> {
            if target != self.address {
                return Ok(false);
            }
            self.calls += 1;
            state.complete_guest_call(self.value)?;
            Ok(true)
        }
    }

    fn test_state_with_executable_code(
        code: &[u8],
        iat: Option<(u64, u64)>,
    ) -> CpuState {
        let budget = MemoryBudget::new(DEFAULT_MEMORY_SIZE * 2);
        let mut memory = GuestAddressSpace::new();
        memory.map_region(&budget, 0, DEFAULT_MEMORY_SIZE).unwrap();
        memory.write(0x1000, code).unwrap();
        if let Some((slot, target)) = iat {
            memory.write(slot, &target.to_le_bytes()).unwrap();
        }
        // Initialise while writable, then explicitly grant RX to both the
        // caller page and the executable shim page.
        memory.protect_range(
            0x1000,
            GUEST_PAGE_SIZE,
            ixr_memory::GuestPageProtection::READ_EXECUTE,
        ).unwrap();
        memory.protect_range(
            0x2000,
            GUEST_PAGE_SIZE,
            ixr_memory::GuestPageProtection::READ_EXECUTE,
        ).unwrap();
        CpuState::try_with_address_space(memory, DEFAULT_MEMORY_SIZE as u64).unwrap()
    }

    #[test]
    fn indirect_iat_call_can_be_intercepted_and_return_to_guest_code() {
        // call qword ptr [rip + 0x7FA] ; ret; IAT slot 0x1800 -> shim 0x2000
        let code = [0xFF, 0x15, 0xFA, 0x07, 0x00, 0x00, 0xC3];
        let mut state = test_state_with_executable_code(&code, Some((0x1800, 0x2000)));

        let mut handler = ReturnConstantOnAddress {
            address: 0x2000,
            value: 0x1234,
            calls: 0,
        };
        execute_x86_64_mapped_in_place_with_handler(
            0x1000,
            code.len(),
            &mut state,
            16,
            &mut handler,
        ).unwrap();

        assert_eq!(handler.calls, 1);
        assert_eq!(state.rax(), 0x1234);
        assert_eq!(state.instruction_pointer(), 0x1000 + code.len() as u64);
    }

    #[test]
    fn indirect_register_call_uses_guest_stack_and_handler_return() {
        let code = [0xFF, 0xD0, 0xC3]; // call rax ; ret
        let mut state = test_state_with_executable_code(&code, None);
        assert!(state.set_register(Register::RAX, 0x2500));

        let mut handler = ReturnConstantOnAddress {
            address: 0x2500,
            value: 77,
            calls: 0,
        };
        execute_x86_64_mapped_in_place_with_handler(
            0x1000,
            code.len(),
            &mut state,
            16,
            &mut handler,
        ).unwrap();

        assert_eq!(handler.calls, 1);
        assert_eq!(state.rax(), 77);
        assert_eq!(state.instruction_pointer(), 0x1000 + code.len() as u64);
    }

}
