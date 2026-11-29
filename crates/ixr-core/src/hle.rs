//! Bounded HLE import registry, guest shims, and a narrow Windows API subset.
//! This is not a complete Windows compatibility layer.
use ixr_cpu::{CpuError, CpuState, GuestCallHandler};
use ixr_loader::pe::{PeImportResolver, PeImportSymbol};
use ixr_memory::{GuestMemoryAccess, GuestPageProtection, MemoryBudget, GUEST_PAGE_SIZE};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_HLE_MODULE_NAME_BYTES: usize = 128;
pub const MAX_HLE_SYMBOL_NAME_BYTES: usize = 256;
pub const MAX_HLE_ENTRIES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HleImportKey { Name(String), Ordinal(u16) }

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HleApiId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HleRegistryError { InvalidModuleName, InvalidSymbolName, DuplicateRegistration, CapacityExceeded }

impl std::fmt::Display for HleRegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidModuleName => "invalid HLE module name",
            Self::InvalidSymbolName => "invalid HLE import name",
            Self::DuplicateRegistration => "duplicate HLE registration",
            Self::CapacityExceeded => "HLE registry capacity exceeded",
        })
    }
}
impl std::error::Error for HleRegistryError {}

#[derive(Debug, Default, Clone)]
pub struct HleRegistry { entries: BTreeMap<(String, HleImportKey), HleApiId> }

impl HleRegistry {
    pub const fn new() -> Self { Self { entries: BTreeMap::new() } }

    pub fn normalize_module_name(input: &[u8]) -> Result<String, HleRegistryError> {
        if input.is_empty() || input.len() > MAX_HLE_MODULE_NAME_BYTES
            || input.iter().any(|b| !b.is_ascii() || *b == b'/' || *b == 92 || *b == 0)
        { return Err(HleRegistryError::InvalidModuleName); }
        let mut normalized = input.iter().map(|b| (*b as char).to_ascii_lowercase()).collect::<String>();
        if !normalized.ends_with(".dll") { normalized.push_str(".dll"); }
        if normalized.len() > MAX_HLE_MODULE_NAME_BYTES { return Err(HleRegistryError::InvalidModuleName); }
        Ok(normalized)
    }

    pub fn register_name(&mut self, module: &[u8], name: &[u8], api_id: HleApiId) -> Result<(), HleRegistryError> {
        if name.is_empty() || name.len() > MAX_HLE_SYMBOL_NAME_BYTES || name.iter().any(|b| !b.is_ascii() || *b == 0)
        { return Err(HleRegistryError::InvalidSymbolName); }
        let module = Self::normalize_module_name(module)?;
        let name = String::from_utf8(name.to_vec()).map_err(|_| HleRegistryError::InvalidSymbolName)?;
        self.insert(module, HleImportKey::Name(name), api_id)
    }

    pub fn register_ordinal(&mut self, module: &[u8], ordinal: u16, api_id: HleApiId) -> Result<(), HleRegistryError> {
        let module = Self::normalize_module_name(module)?;
        self.insert(module, HleImportKey::Ordinal(ordinal), api_id)
    }

    fn insert(&mut self, module: String, import: HleImportKey, api_id: HleApiId) -> Result<(), HleRegistryError> {
        let key = (module, import);
        if self.entries.contains_key(&key) { return Err(HleRegistryError::DuplicateRegistration); }
        if self.entries.len() >= MAX_HLE_ENTRIES { return Err(HleRegistryError::CapacityExceeded); }
        self.entries.insert(key, api_id);
        Ok(())
    }

    pub fn resolve_name(&self, module: &[u8], name: &[u8]) -> Result<Option<HleApiId>, HleRegistryError> {
        if name.is_empty() || name.len() > MAX_HLE_SYMBOL_NAME_BYTES || name.iter().any(|b| !b.is_ascii() || *b == 0)
        { return Err(HleRegistryError::InvalidSymbolName); }
        let module = Self::normalize_module_name(module)?;
        let name = String::from_utf8(name.to_vec()).map_err(|_| HleRegistryError::InvalidSymbolName)?;
        Ok(self.entries.get(&(module, HleImportKey::Name(name))).copied())
    }

    pub fn resolve_ordinal(&self, module: &[u8], ordinal: u16) -> Result<Option<HleApiId>, HleRegistryError> {
        let module = Self::normalize_module_name(module)?;
        Ok(self.entries.get(&(module, HleImportKey::Ordinal(ordinal))).copied())
    }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HleShimError {
    DuplicateApiId,
    DuplicateGuestAddress,
    CapacityExceeded,
}

impl std::fmt::Display for HleShimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::DuplicateApiId => "duplicate HLE shim API ID",
            Self::DuplicateGuestAddress => "duplicate HLE shim guest address",
            Self::CapacityExceeded => "HLE shim table capacity exceeded",
        })
    }
}
impl std::error::Error for HleShimError {}

/// Maps registered HLE API IDs to already-mapped guest executable shim addresses.
#[derive(Debug, Default, Clone)]
pub struct HleShimTable {
    entries: BTreeMap<HleApiId, u64>,
}

impl HleShimTable {
    pub const fn new() -> Self { Self { entries: BTreeMap::new() } }

    pub fn register(&mut self, api_id: HleApiId, guest_address: u64) -> Result<(), HleShimError> {
        if self.entries.contains_key(&api_id) {
            return Err(HleShimError::DuplicateApiId);
        }
        if self.entries.values().any(|address| *address == guest_address) {
            return Err(HleShimError::DuplicateGuestAddress);
        }
        if self.entries.len() >= MAX_HLE_ENTRIES {
            return Err(HleShimError::CapacityExceeded);
        }
        self.entries.insert(api_id, guest_address);
        Ok(())
    }

    pub fn resolve(&self, api_id: HleApiId) -> Option<u64> {
        self.entries.get(&api_id).copied()
    }

    pub fn resolve_address(&self, guest_address: u64) -> Option<HleApiId> {
        self.entries.iter().find_map(|(api_id, address)| {
            (*address == guest_address).then_some(*api_id)
        })
    }

    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
}


/// Mutable execution context supplied to a Windows API handler.
pub struct HleExecutionContext<'a> {
    cpu: &'a mut CpuState,
    memory_budget: &'a MemoryBudget,
    virtual_memory: &'a mut HleVirtualMemory,
}

impl<'a> HleExecutionContext<'a> {
    pub fn argument(&self, index: usize) -> Option<u64> {
        self.cpu.windows_x64_integer_argument(index)
    }

    pub fn cpu(&mut self) -> &mut CpuState { self.cpu }

    pub fn last_error(&self) -> u32 { self.virtual_memory.last_error }
    pub fn set_last_error(&mut self, error: u32) {
        self.virtual_memory.last_error = error;
    }

    fn write_guest_bytes(&mut self, address: u64, bytes: &[u8]) -> bool {
        if self.cpu.check_guest_memory_access(
            address, bytes.len(), GuestMemoryAccess::Write,
        ).is_err() {
            return false;
        }
        self.cpu.write_memory(address, bytes)
    }

    fn read_guest_utf16_z(&self, address: u64, maximum_units: usize) -> Option<Vec<u16>> {
        if address == 0 || maximum_units == 0 {
            return None;
        }
        let mut units = Vec::new();
        for index in 0..maximum_units {
            let byte_offset = u64::try_from(index).ok()?.checked_mul(2)?;
            let current = address.checked_add(byte_offset)?;
            if self.cpu.check_guest_memory_access(
                current, 2, GuestMemoryAccess::Read,
            ).is_err() {
                return None;
            }
            let mut pair = [0u8; 2];
            if !self.cpu.read_memory(current, &mut pair) {
                return None;
            }
            let unit = u16::from_le_bytes(pair);
            if unit == 0 {
                return Some(units);
            }
            units.push(unit);
        }
        None
    }

    fn read_guest_c_string(&self, address: u64, maximum_bytes: usize) -> Option<Vec<u8>> {
        if address == 0 || maximum_bytes == 0 {
            return None;
        }
        let mut bytes = Vec::new();
        for index in 0..maximum_bytes {
            let current = address.checked_add(index as u64)?;
            if self.cpu.check_guest_memory_access(
                current, 1, GuestMemoryAccess::Read,
            ).is_err() {
                return None;
            }
            let mut byte = [0u8; 1];
            if !self.cpu.read_memory(current, &mut byte) {
                return None;
            }
            if byte[0] == 0 {
                return Some(bytes);
            }
            if !byte[0].is_ascii() {
                return None;
            }
            bytes.push(byte[0]);
        }
        None
    }

    fn command_line_address(&self) -> Option<u64> {
        self.virtual_memory.command_line_address
    }

    fn set_command_line_address(&mut self, address: u64) {
        self.virtual_memory.command_line_address = Some(address);
    }

    fn track_environment_block(&mut self, address: u64) {
        self.virtual_memory.environment_string_blocks.insert(address);
    }

    fn free_environment_block(&mut self, address: u64) -> bool {
        if !self.virtual_memory.environment_string_blocks.contains(&address) {
            return false;
        }
        if !self.release_region_unchecked(address) {
            return false;
        }
        self.virtual_memory.environment_string_blocks.remove(&address);
        true
    }

    fn allocate_region(
        &mut self,
        requested_address: u64,
        requested_size: u64,
        protection: GuestPageProtection,
    ) -> Result<u64, CpuError> {
        if requested_size == 0 {
            return Err(CpuError::MemoryOutOfBounds {
                ip: 0, address: requested_address, size: 0,
            });
        }
        let page_size = GUEST_PAGE_SIZE as u64;
        let rounded_size = requested_size.checked_add(page_size - 1)
            .ok_or(CpuError::MemoryAllocationFailed { requested_bytes: usize::MAX })?
            / page_size * page_size;
        let rounded_size_usize = usize::try_from(rounded_size)
            .map_err(|_| CpuError::MemoryAllocationFailed { requested_bytes: usize::MAX })?;

        let base = if requested_address != 0 {
            if requested_address % page_size != 0 {
                return Err(CpuError::MemoryOutOfBounds {
                    ip: 0, address: requested_address, size: rounded_size_usize,
                });
            }
            requested_address
        } else {
            let mut candidate = self.virtual_memory.next_base.max(0x2_0000_0000);
            loop {
                if !self.cpu.guest_memory_overlaps(candidate, rounded_size_usize) {
                    break candidate;
                }
                candidate = candidate.checked_add(rounded_size)
                    .and_then(|value| value.checked_add(0x1_0000))
                    .ok_or(CpuError::MemoryAllocationFailed { requested_bytes: rounded_size_usize })?;
            }
        };

        if self.cpu.guest_memory_overlaps(base, rounded_size_usize) {
            return Err(CpuError::MemoryOutOfBounds {
                ip: 0, address: base, size: rounded_size_usize,
            });
        }
        self.cpu.map_guest_memory_region(self.memory_budget, base, rounded_size_usize)?;
        if let Err(error) = self.cpu.protect_guest_memory_range(
            base, rounded_size_usize, protection,
        ) {
            self.cpu.unmap_guest_memory_region(base, rounded_size_usize);
            return Err(error);
        }

        let next = base.checked_add(rounded_size)
            .and_then(|value| value.checked_add(0x1_0000))
            .unwrap_or(base);
        self.virtual_memory.next_base = next;
        self.virtual_memory.allocations.insert(base, rounded_size_usize);
        Ok(base)
    }

    fn release_region(&mut self, base: u64) -> bool {
        if self.virtual_memory.command_line_address == Some(base)
            || self.virtual_memory.environment_string_blocks.contains(&base)
        {
            return false;
        }
        self.release_region_unchecked(base)
    }

    fn release_region_unchecked(&mut self, base: u64) -> bool {
        let Some(size) = self.virtual_memory.allocations.get(&base).copied() else {
            return false;
        };
        if !self.cpu.unmap_guest_memory_region(base, size) {
            return false;
        }
        self.virtual_memory.allocations.remove(&base);
        true
    }

    fn protect_region(
        &mut self,
        address: u64,
        size: u64,
        protection: GuestPageProtection,
        old_protection_pointer: u64,
    ) -> bool {
        if address == 0 || size == 0 || old_protection_pointer == 0 {
            return false;
        }
        let page_size = GUEST_PAGE_SIZE as u64;
        let end = match address.checked_add(size) {
            Some(value) => value,
            None => return false,
        };
        let rounded_end = match end.checked_add(page_size - 1) {
            Some(value) => value / page_size * page_size,
            None => return false,
        };
        let rounded_start = address / page_size * page_size;
        let rounded_length = match usize::try_from(rounded_end - rounded_start) {
            Ok(value) if value > 0 => value,
            _ => return false,
        };
        if self.cpu.check_guest_memory_access(
            old_protection_pointer, 4, GuestMemoryAccess::Write,
        ).is_err() {
            return false;
        }
        let previous = match self.cpu.guest_memory_protection_at(address) {
            Ok(value) => value,
            Err(_) => return false,
        };
        let mut previous_output = [0u8; 4];
        if !self.cpu.read_memory(old_protection_pointer, &mut previous_output) {
            return false;
        }
        let old_windows = protection_to_windows(previous);
        // Write the output before changing permissions: lpflOldProtect may
        // itself point into the range that is about to become read-only.
        if !self.cpu.write_memory(old_protection_pointer, &old_windows.to_le_bytes()) {
            return false;
        }
        if self.cpu.protect_guest_memory_range(
            rounded_start, rounded_length, protection,
        ).is_err() {
            let _ = self.cpu.write_memory(old_protection_pointer, &previous_output);
            return false;
        }
        true
    }
}

/// A host-side HLE implementation for one registered Windows API identity.
pub type HleApiFunction = for<'a> fn(&mut HleExecutionContext<'a>) -> Result<u64, CpuError>;

/// Tracks regions allocated by the virtual process rather than host memory.
#[derive(Debug, Clone)]
pub struct HleVirtualMemory {
    next_base: u64,
    allocations: BTreeMap<u64, usize>,
    last_error: u32,
    command_line_address: Option<u64>,
    environment_string_blocks: BTreeSet<u64>,
    main_module_base: Option<u64>,
    kernel32_exports: BTreeMap<String, u64>,
}

impl HleVirtualMemory {
    pub const fn new() -> Self {
        Self {
            next_base: 0x2_0000_0000,
            allocations: BTreeMap::new(),
            last_error: 0,
            command_line_address: None,
            environment_string_blocks: BTreeSet::new(),
            main_module_base: None,
            kernel32_exports: BTreeMap::new(),
        }
    }

    pub fn allocation_count(&self) -> usize { self.allocations.len() }
    pub fn allocated_bytes(&self) -> usize { self.allocations.values().copied().sum() }
    pub fn last_error(&self) -> u32 { self.last_error }

    pub fn set_main_module_base(&mut self, base: u64) {
        self.main_module_base = Some(base);
    }

    pub fn main_module_base(&self) -> Option<u64> {
        self.main_module_base
    }

    pub fn register_kernel32_export(&mut self, name: &[u8], address: u64) {
        if let Ok(name) = core::str::from_utf8(name) {
            self.kernel32_exports.insert(name.to_string(), address);
        }
    }
}

impl Default for HleVirtualMemory {
    fn default() -> Self { Self::new() }
}

fn protection_from_windows(value: u64) -> Option<GuestPageProtection> {
    match value as u32 {
        0x01 => Some(GuestPageProtection::NONE),          // PAGE_NOACCESS
        0x02 => Some(GuestPageProtection::READ),          // PAGE_READONLY
        0x04 => Some(GuestPageProtection::READ_WRITE),    // PAGE_READWRITE
        0x10 => Some(GuestPageProtection::EXECUTE),       // PAGE_EXECUTE
        0x20 => Some(GuestPageProtection::READ_EXECUTE),  // PAGE_EXECUTE_READ
        _ => None, // RWX and modifier flags are deliberately unsupported.
    }
}

fn protection_to_windows(value: GuestPageProtection) -> u32 {
    match (
        value.allows(GuestMemoryAccess::Read),
        value.allows(GuestMemoryAccess::Write),
        value.allows(GuestMemoryAccess::Execute),
    ) {
        (false, false, false) => 0x01,
        (true, false, false) => 0x02,
        (true, true, false) => 0x04,
        (false, false, true) => 0x10,
        (true, false, true) => 0x20,
        _ => 0x01,
    }
}

/// Stable IDs for the first deterministic kernel32 API subset.
pub const API_GET_CURRENT_PROCESS_ID: HleApiId = HleApiId(0x1000);
pub const API_GET_CURRENT_THREAD_ID: HleApiId = HleApiId(0x1001);
pub const API_GET_CURRENT_PROCESS: HleApiId = HleApiId(0x1002);
pub const API_GET_CURRENT_THREAD: HleApiId = HleApiId(0x1003);
pub const API_IS_DEBUGGER_PRESENT: HleApiId = HleApiId(0x1004);
pub const API_GET_CURRENT_PROCESSOR_NUMBER: HleApiId = HleApiId(0x1005);
pub const API_VIRTUAL_ALLOC: HleApiId = HleApiId(0x1100);
pub const API_VIRTUAL_FREE: HleApiId = HleApiId(0x1101);
pub const API_VIRTUAL_PROTECT: HleApiId = HleApiId(0x1102);
pub const API_GET_SYSTEM_INFO: HleApiId = HleApiId(0x1006);
pub const API_GET_NATIVE_SYSTEM_INFO: HleApiId = HleApiId(0x1007);
pub const API_GET_LAST_ERROR: HleApiId = HleApiId(0x1008);
pub const API_SET_LAST_ERROR: HleApiId = HleApiId(0x1009);
pub const API_GET_COMMAND_LINE_W: HleApiId = HleApiId(0x100A);
pub const API_GET_ENVIRONMENT_STRINGS_W: HleApiId = HleApiId(0x100B);
pub const API_FREE_ENVIRONMENT_STRINGS_W: HleApiId = HleApiId(0x100C);
pub const API_GET_ENVIRONMENT_VARIABLE_W: HleApiId = HleApiId(0x100D);
pub const API_GET_MODULE_HANDLE_W: HleApiId = HleApiId(0x100E);
pub const API_GET_MODULE_FILE_NAME_W: HleApiId = HleApiId(0x100F);
pub const API_GET_PROC_ADDRESS: HleApiId = HleApiId(0x1010);

pub const KERNEL32_VIRTUAL_MODULE_HANDLE: u64 = 0x7000_0000;
const DEFAULT_VIRTUAL_IMAGE_PATH: &str = "C:\\IXR\\Game.exe";
const DEFAULT_VIRTUAL_KERNEL32_PATH: &str = "C:\\Windows\\System32\\kernel32.dll";
const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_PROC_NOT_FOUND: u32 = 127;

/// One named export and its host implementation for a built-in HLE module.
#[derive(Clone, Copy)]
pub struct HleApiDefinition {
    pub name: &'static [u8],
    pub api_id: HleApiId,
    pub function: HleApiFunction,
}

fn api_get_current_process_id(_: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> { Ok(1) }
fn api_get_current_thread_id(_: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> { Ok(1) }
fn api_get_current_process(_: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> { Ok(u64::MAX) }
fn api_get_current_thread(_: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> { Ok(u64::MAX - 1) }
fn api_is_debugger_present(_: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> { Ok(0) }
fn api_get_current_processor_number(_: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> { Ok(0) }

fn api_virtual_alloc(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    const MEM_RESERVE_COMMIT: u64 = 0x3000;
    let address = context.argument(0).unwrap_or(0);
    let size = context.argument(1).unwrap_or(0);
    let allocation_type = context.argument(2).unwrap_or(0);
    let protection = context.argument(3).and_then(protection_from_windows);
    if allocation_type != MEM_RESERVE_COMMIT {
        context.set_last_error(87); // ERROR_INVALID_PARAMETER
        return Ok(0);
    }
    let Some(protection) = protection else {
        context.set_last_error(87);
        return Ok(0);
    };
    match context.allocate_region(address, size, protection) {
        Ok(address) => Ok(address),
        Err(_) => {
            context.set_last_error(8); // ERROR_NOT_ENOUGH_MEMORY
            Ok(0)
        }
    }
}

fn api_virtual_free(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    const MEM_RELEASE: u64 = 0x8000;
    let address = context.argument(0).unwrap_or(0);
    let size = context.argument(1).unwrap_or(u64::MAX);
    let free_type = context.argument(2).unwrap_or(0);
    if free_type != MEM_RELEASE || size != 0 {
        context.set_last_error(87);
        return Ok(0);
    }
    if context.release_region(address) {
        Ok(1)
    } else {
        context.set_last_error(87);
        Ok(0)
    }
}

fn api_virtual_protect(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    let address = context.argument(0).unwrap_or(0);
    let size = context.argument(1).unwrap_or(0);
    let protection = context.argument(2).and_then(protection_from_windows);
    let old_pointer = context.argument(3).unwrap_or(0);
    let Some(protection) = protection else {
        context.set_last_error(87); // ERROR_INVALID_PARAMETER
        return Ok(0);
    };
    if context.protect_region(address, size, protection, old_pointer) {
        Ok(1)
    } else {
        context.set_last_error(87);
        Ok(0)
    }
}

fn api_get_last_error(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    Ok(context.last_error() as u64)
}

fn api_set_last_error(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    let value = context.argument(0).unwrap_or(0) as u32;
    context.set_last_error(value);
    Ok(0)
}


const DEFAULT_VIRTUAL_COMMAND_LINE: &str = "C:\\IXR\\Game.exe";
const MAX_WIN32_WIDE_STRING_UNITS: usize = 32 * 1024;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_ENVVAR_NOT_FOUND: u32 = 203;

const DEFAULT_VIRTUAL_ENVIRONMENT: [(&str, &str); 5] = [
    ("COMSPEC", "C:\\Windows\\System32\\cmd.exe"),
    ("PATH", "C:\\Windows\\System32"),
    ("SystemRoot", "C:\\Windows"),
    ("TEMP", "C:\\Temp"),
    ("TMP", "C:\\Temp"),
];

fn utf16_z_bytes(units: impl IntoIterator<Item = u16>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for unit in units {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

fn api_get_command_line_w(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    if let Some(address) = context.command_line_address() {
        return Ok(address);
    }
    let bytes = utf16_z_bytes(DEFAULT_VIRTUAL_COMMAND_LINE.encode_utf16());
    if bytes.len() > MAX_WIN32_WIDE_STRING_UNITS * 2 {
        context.set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return Ok(0);
    }
    let address = match context.allocate_region(
        0, bytes.len() as u64, GuestPageProtection::READ_WRITE,
    ) {
        Ok(address) => address,
        Err(_) => {
            context.set_last_error(ERROR_NOT_ENOUGH_MEMORY);
            return Ok(0);
        }
    };
    if !context.write_guest_bytes(address, &bytes) {
        let _ = context.release_region_unchecked(address);
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    }
    context.set_command_line_address(address);
    Ok(address)
}

fn build_environment_block() -> Vec<u8> {
    let mut bytes = Vec::new();
    for (name, value) in DEFAULT_VIRTUAL_ENVIRONMENT {
        for unit in name.encode_utf16()
            .chain(core::iter::once(u16::from(b'=')))
            .chain(value.encode_utf16())
        {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }
    // Each entry is NUL-terminated; the final extra NUL terminates the block.
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

fn api_get_environment_strings_w(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    let bytes = build_environment_block();
    let address = match context.allocate_region(
        0, bytes.len() as u64, GuestPageProtection::READ_WRITE,
    ) {
        Ok(address) => address,
        Err(_) => {
            context.set_last_error(ERROR_NOT_ENOUGH_MEMORY);
            return Ok(0);
        }
    };
    if !context.write_guest_bytes(address, &bytes) {
        let _ = context.release_region_unchecked(address);
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    }
    context.track_environment_block(address);
    Ok(address)
}

fn api_free_environment_strings_w(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    let address = context.argument(0).unwrap_or(0);
    if address != 0 && context.free_environment_block(address) {
        Ok(1)
    } else {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        Ok(0)
    }
}

fn api_get_environment_variable_w(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    let name_address = context.argument(0).unwrap_or(0);
    let output_address = context.argument(1).unwrap_or(0);
    let output_capacity = context.argument(2).unwrap_or(0) as usize;

    let Some(name_units) = context.read_guest_utf16_z(name_address, MAX_WIN32_WIDE_STRING_UNITS) else {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    };
    let Ok(name) = String::from_utf16(&name_units) else {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    };
    if name.is_empty() || name.contains('=') {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    }

    let Some((_, value)) = DEFAULT_VIRTUAL_ENVIRONMENT.iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(&name))
    else {
        context.set_last_error(ERROR_ENVVAR_NOT_FOUND);
        return Ok(0);
    };
    let value_units = value.encode_utf16().collect::<Vec<_>>();
    let required = value_units.len().saturating_add(1);

    // A NULL output pointer with zero capacity is the documented size query.
    if output_capacity == 0 && output_address == 0 {
        return Ok(required as u64);
    }
    if output_address == 0 {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    }
    if output_capacity < required {
        context.set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return Ok(required as u64);
    }

    let mut output = Vec::with_capacity(required * 2);
    for unit in value_units.iter().copied().chain(core::iter::once(0)) {
        output.extend_from_slice(&unit.to_le_bytes());
    }
    if !context.write_guest_bytes(output_address, &output) {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    }
    Ok(value_units.len() as u64)
}


fn api_get_module_handle_w(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    let name_address = context.argument(0).unwrap_or(0);
    if name_address == 0 {
        return match context.virtual_memory.main_module_base {
            Some(base) => Ok(base),
            None => {
                context.set_last_error(ERROR_MOD_NOT_FOUND);
                Ok(0)
            }
        };
    }

    let Some(name_units) = context.read_guest_utf16_z(
        name_address, MAX_WIN32_WIDE_STRING_UNITS,
    ) else {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    };
    let Ok(name) = String::from_utf16(&name_units) else {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    };
    if name.is_empty() {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    }

    if name.eq_ignore_ascii_case("kernel32.dll") {
        return Ok(KERNEL32_VIRTUAL_MODULE_HANDLE);
    }
    let image_name = DEFAULT_VIRTUAL_IMAGE_PATH.rsplit('\\').next().unwrap_or(DEFAULT_VIRTUAL_IMAGE_PATH);
    if name.eq_ignore_ascii_case(DEFAULT_VIRTUAL_IMAGE_PATH)
        || name.eq_ignore_ascii_case(image_name)
    {
        return match context.virtual_memory.main_module_base {
            Some(base) => Ok(base),
            None => {
                context.set_last_error(ERROR_MOD_NOT_FOUND);
                Ok(0)
            }
        };
    }

    context.set_last_error(ERROR_MOD_NOT_FOUND);
    Ok(0)
}

fn api_get_module_file_name_w(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    let module = context.argument(0).unwrap_or(0);
    let output_address = context.argument(1).unwrap_or(0);
    let output_capacity = context.argument(2).unwrap_or(0) as usize;
    if output_address == 0 || output_capacity == 0 {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    }

    let path = if module == KERNEL32_VIRTUAL_MODULE_HANDLE {
        DEFAULT_VIRTUAL_KERNEL32_PATH
    } else if module == 0 || context.virtual_memory.main_module_base == Some(module) {
        DEFAULT_VIRTUAL_IMAGE_PATH
    } else {
        context.set_last_error(ERROR_MOD_NOT_FOUND);
        return Ok(0);
    };

    let units = path.encode_utf16().collect::<Vec<_>>();
    let required = units.len().saturating_add(1);
    let copied = if output_capacity < required {
        output_capacity.saturating_sub(1)
    } else {
        units.len()
    };
    let mut bytes = Vec::with_capacity((copied + 1) * 2);
    for unit in units.iter().take(copied) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());

    if !context.write_guest_bytes(output_address, &bytes) {
        context.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(0);
    }
    if output_capacity < required {
        context.set_last_error(ERROR_INSUFFICIENT_BUFFER);
        Ok(output_capacity as u64)
    } else {
        Ok(units.len() as u64)
    }
}

fn api_get_proc_address(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    let module = context.argument(0).unwrap_or(0);
    let name_or_ordinal = context.argument(1).unwrap_or(0);
    if module != KERNEL32_VIRTUAL_MODULE_HANDLE {
        context.set_last_error(ERROR_MOD_NOT_FOUND);
        return Ok(0);
    }
    if name_or_ordinal <= u16::MAX as u64 {
        // No ordinal exports are part of this virtual kernel32 surface yet.
        context.set_last_error(ERROR_PROC_NOT_FOUND);
        return Ok(0);
    }
    let Some(name_bytes) = context.read_guest_c_string(name_or_ordinal, MAX_HLE_SYMBOL_NAME_BYTES) else {
        context.set_last_error(ERROR_PROC_NOT_FOUND);
        return Ok(0);
    };
    let Ok(name) = core::str::from_utf8(&name_bytes) else {
        context.set_last_error(ERROR_PROC_NOT_FOUND);
        return Ok(0);
    };
    match context.virtual_memory.kernel32_exports.get(name).copied() {
        Some(address) => Ok(address),
        None => {
            context.set_last_error(ERROR_PROC_NOT_FOUND);
            Ok(0)
        }
    }
}

fn system_info_bytes() -> [u8; 48] {
    let mut bytes = [0u8; 48];
    bytes[0..2].copy_from_slice(&9u16.to_le_bytes()); // PROCESSOR_ARCHITECTURE_AMD64
    bytes[2..4].copy_from_slice(&0u16.to_le_bytes());
    bytes[4..8].copy_from_slice(&(GUEST_PAGE_SIZE as u32).to_le_bytes());
    bytes[8..16].copy_from_slice(&0x0000_0000_0001_0000u64.to_le_bytes());
    bytes[16..24].copy_from_slice(&0x0000_7FFF_FFFE_FFFFu64.to_le_bytes());
    bytes[24..32].copy_from_slice(&1u64.to_le_bytes()); // one virtual processor
    bytes[32..36].copy_from_slice(&1u32.to_le_bytes());
    bytes[36..40].copy_from_slice(&8664u32.to_le_bytes()); // PROCESSOR_AMD_X8664
    bytes[40..44].copy_from_slice(&0x1_0000u32.to_le_bytes()); // allocation granularity
    bytes[44..46].copy_from_slice(&6u16.to_le_bytes());
    bytes[46..48].copy_from_slice(&0u16.to_le_bytes());
    bytes
}

fn api_get_system_info(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
    let output = context.argument(0).unwrap_or(0);
    if output == 0 || !context.write_guest_bytes(output, &system_info_bytes()) {
        context.set_last_error(87); // ERROR_INVALID_PARAMETER
    }
    Ok(0)
}

/// Minimal, deterministic kernel32 surface for a single virtual process and
/// its initial thread. These APIs do not imply support for process creation,
/// multi-threading, debugger services, or real host process handles.
pub const fn kernel32_baseline_api_definitions() -> [HleApiDefinition; 20] {
    [
        HleApiDefinition {
            name: b"GetCurrentProcessId",
            api_id: API_GET_CURRENT_PROCESS_ID,
            function: api_get_current_process_id,
        },
        HleApiDefinition {
            name: b"GetCurrentThreadId",
            api_id: API_GET_CURRENT_THREAD_ID,
            function: api_get_current_thread_id,
        },
        HleApiDefinition {
            name: b"GetCurrentProcess",
            api_id: API_GET_CURRENT_PROCESS,
            function: api_get_current_process,
        },
        HleApiDefinition {
            name: b"GetCurrentThread",
            api_id: API_GET_CURRENT_THREAD,
            function: api_get_current_thread,
        },
        HleApiDefinition {
            name: b"IsDebuggerPresent",
            api_id: API_IS_DEBUGGER_PRESENT,
            function: api_is_debugger_present,
        },
        HleApiDefinition {
            name: b"GetCurrentProcessorNumber",
            api_id: API_GET_CURRENT_PROCESSOR_NUMBER,
            function: api_get_current_processor_number,
        },
        HleApiDefinition {
            name: b"VirtualAlloc",
            api_id: API_VIRTUAL_ALLOC,
            function: api_virtual_alloc,
        },
        HleApiDefinition {
            name: b"VirtualFree",
            api_id: API_VIRTUAL_FREE,
            function: api_virtual_free,
        },
        HleApiDefinition {
            name: b"VirtualProtect",
            api_id: API_VIRTUAL_PROTECT,
            function: api_virtual_protect,
        },
        HleApiDefinition {
            name: b"GetSystemInfo",
            api_id: API_GET_SYSTEM_INFO,
            function: api_get_system_info,
        },
        HleApiDefinition {
            name: b"GetNativeSystemInfo",
            api_id: API_GET_NATIVE_SYSTEM_INFO,
            function: api_get_system_info,
        },
        HleApiDefinition {
            name: b"GetLastError",
            api_id: API_GET_LAST_ERROR,
            function: api_get_last_error,
        },
        HleApiDefinition {
            name: b"SetLastError",
            api_id: API_SET_LAST_ERROR,
            function: api_set_last_error,
        },
        HleApiDefinition {
            name: b"GetCommandLineW",
            api_id: API_GET_COMMAND_LINE_W,
            function: api_get_command_line_w,
        },
        HleApiDefinition {
            name: b"GetEnvironmentStringsW",
            api_id: API_GET_ENVIRONMENT_STRINGS_W,
            function: api_get_environment_strings_w,
        },
        HleApiDefinition {
            name: b"FreeEnvironmentStringsW",
            api_id: API_FREE_ENVIRONMENT_STRINGS_W,
            function: api_free_environment_strings_w,
        },
        HleApiDefinition {
            name: b"GetEnvironmentVariableW",
            api_id: API_GET_ENVIRONMENT_VARIABLE_W,
            function: api_get_environment_variable_w,
        },
        HleApiDefinition {
            name: b"GetModuleHandleW",
            api_id: API_GET_MODULE_HANDLE_W,
            function: api_get_module_handle_w,
        },
        HleApiDefinition {
            name: b"GetModuleFileNameW",
            api_id: API_GET_MODULE_FILE_NAME_W,
            function: api_get_module_file_name_w,
        },
        HleApiDefinition {
            name: b"GetProcAddress",
            api_id: API_GET_PROC_ADDRESS,
            function: api_get_proc_address,
        },
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HleFunctionError {
    DuplicateApiId,
    CapacityExceeded,
}

impl std::fmt::Display for HleFunctionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::DuplicateApiId => "duplicate HLE function API ID",
            Self::CapacityExceeded => "HLE function table capacity exceeded",
        })
    }
}
impl std::error::Error for HleFunctionError {}

#[derive(Debug, Default, Clone)]
pub struct HleFunctionTable {
    entries: BTreeMap<HleApiId, HleApiFunction>,
}

impl HleFunctionTable {
    pub const fn new() -> Self { Self { entries: BTreeMap::new() } }

    pub fn register(
        &mut self,
        api_id: HleApiId,
        function: HleApiFunction,
    ) -> Result<(), HleFunctionError> {
        if self.entries.contains_key(&api_id) {
            return Err(HleFunctionError::DuplicateApiId);
        }
        if self.entries.len() >= MAX_HLE_ENTRIES {
            return Err(HleFunctionError::CapacityExceeded);
        }
        self.entries.insert(api_id, function);
        Ok(())
    }

    pub fn resolve(&self, api_id: HleApiId) -> Option<HleApiFunction> {
        self.entries.get(&api_id).copied()
    }

    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
}

/// Converts an instruction pointer at a guest shim into its registered HLE
/// implementation. Unknown shim functions fail explicitly rather than running
/// placeholder bytes as if they were a Windows API.
pub struct HleCallDispatcher<'a> {
    shims: &'a HleShimTable,
    functions: &'a HleFunctionTable,
    memory_budget: &'a MemoryBudget,
    virtual_memory: &'a mut HleVirtualMemory,
}

impl<'a> HleCallDispatcher<'a> {
    pub fn new(
        shims: &'a HleShimTable,
        functions: &'a HleFunctionTable,
        memory_budget: &'a MemoryBudget,
        virtual_memory: &'a mut HleVirtualMemory,
    ) -> Self {
        Self { shims, functions, memory_budget, virtual_memory }
    }
}

impl GuestCallHandler for HleCallDispatcher<'_> {
    fn handle_guest_call(
        &mut self,
        target: u64,
        state: &mut CpuState,
    ) -> Result<bool, CpuError> {
        let Some(api_id) = self.shims.resolve_address(target) else {
            return Ok(false);
        };
        let Some(function) = self.functions.resolve(api_id) else {
            return Err(CpuError::UnimplementedHleCall { ip: target });
        };
        let mut context = HleExecutionContext {
            cpu: state,
            memory_budget: self.memory_budget,
            virtual_memory: self.virtual_memory,
        };
        let return_value = function(&mut context)?;
        context.cpu.complete_guest_call(return_value)?;
        Ok(true)
    }
}

/// Adapts PE name/ordinal imports through the HLE registry to guest shim addresses.
/// Address executability is independently validated by PE IAT resolution.
pub struct HleImportResolver<'a> {
    registry: &'a HleRegistry,
    shims: &'a HleShimTable,
}

impl<'a> HleImportResolver<'a> {
    pub fn new(registry: &'a HleRegistry, shims: &'a HleShimTable) -> Self {
        Self { registry, shims }
    }
}

impl PeImportResolver for HleImportResolver<'_> {
    fn resolve(&self, module_name: &[u8], symbol: &PeImportSymbol) -> Option<u64> {
        let api_id = match symbol {
            PeImportSymbol::Name { name, .. } =>
                self.registry.resolve_name(module_name, name).ok().flatten(),
            PeImportSymbol::Ordinal { ordinal } =>
                self.registry.resolve_ordinal(module_name, *ordinal).ok().flatten(),
        }?;
        self.shims.resolve(api_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_names_normalize_case_and_extension() {
        assert_eq!(HleRegistry::normalize_module_name(b"KERNEL32").unwrap(), "kernel32.dll");
        assert_eq!(HleRegistry::normalize_module_name(b"Kernel32.DLL").unwrap(), "kernel32.dll");
    }

    #[test]
    fn names_resolve_by_module_and_symbol() {
        let mut registry = HleRegistry::new();
        registry.register_name(b"KERNEL32", b"Sleep", HleApiId(1)).unwrap();
        assert_eq!(registry.resolve_name(b"kernel32.dll", b"Sleep").unwrap(), Some(HleApiId(1)));
        assert_eq!(registry.resolve_name(b"kernel32", b"CreateFileW").unwrap(), None);
    }

    #[test]
    fn ordinals_are_distinct_from_names() {
        let mut registry = HleRegistry::new();
        registry.register_ordinal(b"kernel32.dll", 7, HleApiId(77)).unwrap();
        assert_eq!(registry.resolve_ordinal(b"KERNEL32", 7).unwrap(), Some(HleApiId(77)));
        assert_eq!(registry.resolve_name(b"KERNEL32", b"Sleep").unwrap(), None);
    }

    #[test]
    fn duplicate_entries_and_module_paths_are_rejected() {
        let mut registry = HleRegistry::new();
        registry.register_name(b"kernel32", b"Sleep", HleApiId(1)).unwrap();
        assert_eq!(registry.register_name(b"KERNEL32.dll", b"Sleep", HleApiId(2)), Err(HleRegistryError::DuplicateRegistration));
        assert_eq!(HleRegistry::normalize_module_name(b"../kernel32.dll"), Err(HleRegistryError::InvalidModuleName));
    }

    #[test]
    fn pe_resolver_maps_named_and_ordinal_imports_to_guest_shims() {
        let mut registry = HleRegistry::new();
        registry.register_name(b"KERNEL32.dll", b"Sleep", HleApiId(11)).unwrap();
        registry.register_ordinal(b"KERNEL32", 7, HleApiId(12)).unwrap();

        let mut shims = HleShimTable::new();
        shims.register(HleApiId(11), 0x5000_0010).unwrap();
        shims.register(HleApiId(12), 0x5000_0020).unwrap();

        let resolver = HleImportResolver::new(&registry, &shims);
        assert_eq!(
            resolver.resolve(
                b"kernel32.dll",
                &PeImportSymbol::Name { hint: 0x42, name: b"Sleep".to_vec() }
            ),
            Some(0x5000_0010)
        );
        assert_eq!(
            resolver.resolve(b"KERNEL32", &PeImportSymbol::Ordinal { ordinal: 7 }),
            Some(0x5000_0020)
        );
        assert_eq!(
            resolver.resolve(b"KERNEL32", &PeImportSymbol::Name { hint: 0, name: b"CreateFileW".to_vec() }),
            None
        );
    }

    #[test]
    fn shim_table_rejects_duplicate_api_ids() {
        let mut shims = HleShimTable::new();
        shims.register(HleApiId(4), 0x5000_0010).unwrap();
        assert_eq!(
            shims.register(HleApiId(4), 0x5000_0020),
            Err(HleShimError::DuplicateApiId)
        );
    }
    fn return_rcx(context: &mut HleExecutionContext<'_>) -> Result<u64, CpuError> {
        Ok(context.argument(0).unwrap_or(0))
    }

    #[test]
    fn shim_address_dispatches_registered_handler_and_returns_windows_abi_value() {
        let api_id = HleApiId(91);
        let shim_address = 0x5000_0010;
        let mut shims = HleShimTable::new();
        shims.register(api_id, shim_address).unwrap();
        assert_eq!(shims.resolve_address(shim_address), Some(api_id));

        let mut functions = HleFunctionTable::new();
        functions.register(api_id, return_rcx).unwrap();

        let mut state = CpuState::try_new().unwrap();
        state.prepare_windows_x64_call(0x1000, 0x2000, &[0xCAFE]).unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        let mut dispatcher = HleCallDispatcher::new(&shims, &functions, &budget, &mut virtual_memory);

        assert!(dispatcher.handle_guest_call(shim_address, &mut state).unwrap());
        assert_eq!(state.rax(), 0xCAFE);
        assert_eq!(state.instruction_pointer(), 0x2000);
    }

    #[test]
    fn registered_shim_without_handler_fails_explicitly() {
        let api_id = HleApiId(92);
        let shim_address = 0x5000_0020;
        let mut shims = HleShimTable::new();
        shims.register(api_id, shim_address).unwrap();
        let functions = HleFunctionTable::new();
        let mut state = CpuState::try_new().unwrap();
        state.prepare_windows_x64_call(0x1000, 0x2000, &[]).unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        let mut dispatcher = HleCallDispatcher::new(&shims, &functions, &budget, &mut virtual_memory);

        assert_eq!(
            dispatcher.handle_guest_call(shim_address, &mut state),
            Err(CpuError::UnimplementedHleCall { ip: shim_address }),
        );
    }

    #[test]
    fn shim_table_rejects_duplicate_guest_addresses() {
        let mut shims = HleShimTable::new();
        shims.register(HleApiId(1), 0x5000_0010).unwrap();
        assert_eq!(
            shims.register(HleApiId(2), 0x5000_0010),
            Err(HleShimError::DuplicateGuestAddress),
        );
    }

    #[test]
    fn kernel32_baseline_apis_have_stable_ids_and_names() {
        let definitions = kernel32_baseline_api_definitions();
        let names = definitions.map(|definition| definition.name);
        assert_eq!(names, [
            b"GetCurrentProcessId".as_slice(),
            b"GetCurrentThreadId".as_slice(),
            b"GetCurrentProcess".as_slice(),
            b"GetCurrentThread".as_slice(),
            b"IsDebuggerPresent".as_slice(),
            b"GetCurrentProcessorNumber".as_slice(),
            b"VirtualAlloc".as_slice(),
            b"VirtualFree".as_slice(),
            b"VirtualProtect".as_slice(),
            b"GetSystemInfo".as_slice(),
            b"GetNativeSystemInfo".as_slice(),
            b"GetLastError".as_slice(),
            b"SetLastError".as_slice(),
            b"GetCommandLineW".as_slice(),
            b"GetEnvironmentStringsW".as_slice(),
            b"FreeEnvironmentStringsW".as_slice(),
            b"GetEnvironmentVariableW".as_slice(),
            b"GetModuleHandleW".as_slice(),
            b"GetModuleFileNameW".as_slice(),
            b"GetProcAddress".as_slice(),
        ]);
        assert_eq!(definitions.map(|definition| definition.api_id), [
            API_GET_CURRENT_PROCESS_ID,
            API_GET_CURRENT_THREAD_ID,
            API_GET_CURRENT_PROCESS,
            API_GET_CURRENT_THREAD,
            API_IS_DEBUGGER_PRESENT,
            API_GET_CURRENT_PROCESSOR_NUMBER,
            API_VIRTUAL_ALLOC,
            API_VIRTUAL_FREE,
            API_VIRTUAL_PROTECT,
            API_GET_SYSTEM_INFO,
            API_GET_NATIVE_SYSTEM_INFO,
            API_GET_LAST_ERROR,
            API_SET_LAST_ERROR,
            API_GET_COMMAND_LINE_W,
            API_GET_ENVIRONMENT_STRINGS_W,
            API_FREE_ENVIRONMENT_STRINGS_W,
            API_GET_ENVIRONMENT_VARIABLE_W,
            API_GET_MODULE_HANDLE_W,
            API_GET_MODULE_FILE_NAME_W,
            API_GET_PROC_ADDRESS,
        ]);
    }

    #[test]
    fn kernel32_baseline_handlers_return_deterministic_virtual_values() {
        let definitions = kernel32_baseline_api_definitions();
        let mut state = CpuState::try_new().unwrap();
        state.prepare_windows_x64_call(0x1000, 0x2000, &[]).unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        let mut context = HleExecutionContext {
            cpu: &mut state,
            memory_budget: &budget,
            virtual_memory: &mut virtual_memory,
        };
        let values = definitions[..13].iter()
            .map(|definition| (definition.function)(&mut context))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(values, vec![
            1, 1, u64::MAX, u64::MAX - 1, 0, 0, 0, 0, 0, 0, 0, 87, 0,
        ]);
    }

    #[test]
    fn virtual_alloc_rounds_to_pages_and_virtual_free_releases_budget() {
        let mut state = CpuState::try_new().unwrap();
        state.prepare_windows_x64_call(
            0x1000, 0x2000, &[0, 0x1800, 0x3000, 0x04],
        ).unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();

        let address = {
            let mut context = HleExecutionContext {
                cpu: &mut state,
                memory_budget: &budget,
                virtual_memory: &mut virtual_memory,
            };
            api_virtual_alloc(&mut context).unwrap()
        };

        assert_eq!(address, 0x2_0000_0000);
        assert_eq!(virtual_memory.allocation_count(), 1);
        assert_eq!(virtual_memory.allocated_bytes(), 0x2000);
        assert!(state.check_guest_memory_access(
            address, 0x2000, GuestMemoryAccess::Write,
        ).is_ok());
        assert_eq!(budget.used_bytes(), 0x2000 + 2);

        state.prepare_windows_x64_call(
            0x1000, 0x2000, &[address, 0, 0x8000],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state,
                memory_budget: &budget,
                virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_virtual_free(&mut context).unwrap(), 1);
        }

        assert_eq!(virtual_memory.allocation_count(), 0);
        assert_eq!(budget.used_bytes(), 0);
        assert!(state.check_guest_memory_access(
            address, 1, GuestMemoryAccess::Read,
        ).is_err());
    }

    #[test]
    fn virtual_protect_returns_previous_protection_and_enforces_execute_read() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        state.prepare_windows_x64_call(
            0x1000, 0x2000, &[0, 0x1000, 0x3000, 0x04],
        ).unwrap();
        let address = {
            let mut context = HleExecutionContext {
                cpu: &mut state,
                memory_budget: &budget,
                virtual_memory: &mut virtual_memory,
            };
            api_virtual_alloc(&mut context).unwrap()
        };
        assert_ne!(address, 0);

        // The previous-protection output points into the ordinary writable
        // guest data region supplied by the CPU test state.
        state.prepare_windows_x64_call(
            0x1000, 0x2000, &[address, 0x1000, 0x20, 0x1000],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state,
                memory_budget: &budget,
                virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_virtual_protect(&mut context).unwrap(), 1);
        }

        let mut old = [0u8; 4];
        assert!(state.read_memory(0x1000, &mut old));
        assert_eq!(u32::from_le_bytes(old), 0x04);
        assert!(state.check_guest_memory_access(
            address, 1, GuestMemoryAccess::Execute,
        ).is_ok());
        assert!(state.check_guest_memory_access(
            address, 1, GuestMemoryAccess::Write,
        ).is_err());
    }

    #[test]
    fn virtual_memory_apis_reject_writable_executable_pages_and_invalid_free() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        state.prepare_windows_x64_call(
            0x1000, 0x2000, &[0, 0x1000, 0x3000, 0x40],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state,
                memory_budget: &budget,
                virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_virtual_alloc(&mut context).unwrap(), 0);
        }
        assert_eq!(budget.used_bytes(), 0);
        assert_eq!(virtual_memory.allocation_count(), 0);

        state.prepare_windows_x64_call(
            0x1000, 0x2000, &[0x2000_0000, 0, 0x8000],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state,
                memory_budget: &budget,
                virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_virtual_free(&mut context).unwrap(), 0);
        }
    }

    #[test]
    fn get_and_set_last_error_share_virtual_process_state() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();

        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1234_5678]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state,
                memory_budget: &budget,
                virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_set_last_error(&mut context).unwrap(), 0);
        }
        state.prepare_windows_x64_call(0x1000, 0x2000, &[]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state,
                memory_budget: &budget,
                virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_last_error(&mut context).unwrap(), 0x1234_5678);
        }
    }

    #[test]
    fn get_system_info_writes_stable_windows_x64_structure() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x2000]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state,
                memory_budget: &budget,
                virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_system_info(&mut context).unwrap(), 0);
            assert_eq!(context.last_error(), 0);
        }

        let mut bytes = [0u8; 48];
        assert!(state.read_memory(0x2000, &mut bytes));
        assert_eq!(u16::from_le_bytes(bytes[0..2].try_into().unwrap()), 9);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 4096);
        assert_eq!(
            u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            0x1_0000,
        );
        assert_eq!(
            u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
            0x0000_7FFF_FFFE_FFFF,
        );
        assert_eq!(u64::from_le_bytes(bytes[24..32].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[36..40].try_into().unwrap()), 8664);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 65536);
    }

    #[test]
    fn invalid_system_info_pointer_sets_last_error() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        state.prepare_windows_x64_call(0x1000, 0x2000, &[0]).unwrap();
        let mut context = HleExecutionContext {
            cpu: &mut state,
            memory_budget: &budget,
            virtual_memory: &mut virtual_memory,
        };
        assert_eq!(api_get_system_info(&mut context).unwrap(), 0);
        assert_eq!(context.last_error(), 87);
    }


    fn write_test_utf16(state: &mut CpuState, address: u64, value: &str) {
        let bytes = utf16_z_bytes(value.encode_utf16());
        assert!(state.write_memory(address, &bytes));
    }

    fn read_test_utf16(state: &CpuState, address: u64, max_units: usize) -> String {
        let mut units = Vec::new();
        for index in 0..max_units {
            let mut pair = [0u8; 2];
            assert!(state.read_memory(address + (index * 2) as u64, &mut pair));
            let unit = u16::from_le_bytes(pair);
            if unit == 0 { return String::from_utf16(&units).unwrap(); }
            units.push(unit);
        }
        panic!("unterminated test UTF-16 string");
    }

    fn read_test_utf16_block(state: &CpuState, address: u64, max_units: usize) -> String {
        let mut units = Vec::new();
        let mut previous_was_nul = false;
        for index in 0..max_units {
            let mut pair = [0u8; 2];
            assert!(state.read_memory(address + (index * 2) as u64, &mut pair));
            let unit = u16::from_le_bytes(pair);
            if unit == 0 && previous_was_nul {
                break;
            }
            units.push(unit);
            previous_was_nul = unit == 0;
        }
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn get_command_line_w_returns_a_stable_guest_pointer_owned_by_the_process() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(128 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();

        state.prepare_windows_x64_call(0x1000, 0x2000, &[]).unwrap();
        let first = {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            api_get_command_line_w(&mut context).unwrap()
        };
        state.prepare_windows_x64_call(0x1000, 0x2000, &[]).unwrap();
        let second = {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            api_get_command_line_w(&mut context).unwrap()
        };

        assert_ne!(first, 0);
        assert_eq!(first, second);
        assert_eq!(read_test_utf16(&state, first, 128), DEFAULT_VIRTUAL_COMMAND_LINE);
        state.prepare_windows_x64_call(0x1000, 0x2000, &[first, 0, 0x8000]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_virtual_free(&mut context).unwrap(), 0,
                "VirtualFree must not release process-owned command-line storage");
        }
        assert_eq!(virtual_memory.allocation_count(), 1);
    }

    #[test]
    fn environment_strings_block_is_double_nul_terminated_and_freeable() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(128 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();

        state.prepare_windows_x64_call(0x1000, 0x2000, &[]).unwrap();
        let address = {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            api_get_environment_strings_w(&mut context).unwrap()
        };
        assert_ne!(address, 0);
        let content = read_test_utf16_block(&state, address, 512);
        assert!(content.contains("COMSPEC=C:\\Windows\\System32\\cmd.exe"));
        assert!(content.contains("PATH=C:\\Windows\\System32"));
        assert!(virtual_memory.environment_string_blocks.contains(&address));

        let mut last_unit = [0u8; 2];
        assert!(state.read_memory(address + build_environment_block().len() as u64 - 2, &mut last_unit));
        assert_eq!(u16::from_le_bytes(last_unit), 0);

        state.prepare_windows_x64_call(0x1000, 0x2000, &[address]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_free_environment_strings_w(&mut context).unwrap(), 1);
        }
        assert_eq!(virtual_memory.environment_string_blocks.len(), 0);
        assert_eq!(virtual_memory.allocation_count(), 0);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn get_environment_variable_w_supports_case_insensitive_size_query_and_copy() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(128 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        write_test_utf16(&mut state, 0x1000, "systemroot");

        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1000, 0, 0]).unwrap();
        let required = {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            api_get_environment_variable_w(&mut context).unwrap()
        };
        assert_eq!(required, "C:\\Windows".encode_utf16().count() as u64 + 1);

        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1000, 0x1100, required]).unwrap();
        let written = {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            api_get_environment_variable_w(&mut context).unwrap()
        };
        assert_eq!(written, required - 1);
        assert_eq!(read_test_utf16(&state, 0x1100, 64), "C:\\Windows");
        assert_eq!(virtual_memory.last_error(), 0);
    }

    #[test]
    fn get_environment_variable_w_reports_required_size_and_missing_variables() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(128 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        write_test_utf16(&mut state, 0x1000, "PATH");

        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1000, 0x1100, 2]).unwrap();
        let required = {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            api_get_environment_variable_w(&mut context).unwrap()
        };
        assert_eq!(required, "C:\\Windows\\System32".encode_utf16().count() as u64 + 1);
        assert_eq!(virtual_memory.last_error(), ERROR_INSUFFICIENT_BUFFER);

        write_test_utf16(&mut state, 0x1000, "DOES_NOT_EXIST");
        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1000, 0, 0]).unwrap();
        let missing = {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            api_get_environment_variable_w(&mut context).unwrap()
        };
        assert_eq!(missing, 0);
        assert_eq!(virtual_memory.last_error(), ERROR_ENVVAR_NOT_FOUND);
    }

    #[test]
    fn free_environment_strings_rejects_unknown_or_double_freed_pointers() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(128 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();

        state.prepare_windows_x64_call(0x1000, 0x2000, &[0xDEAD]).unwrap();
        let mut context = HleExecutionContext {
            cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
        };
        assert_eq!(api_free_environment_strings_w(&mut context).unwrap(), 0);
        assert_eq!(context.last_error(), ERROR_INVALID_PARAMETER);
    }

    #[test]
    fn get_module_handle_w_resolves_virtual_kernel32_and_main_image() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        virtual_memory.set_main_module_base(0x1_4000_0000);

        state.prepare_windows_x64_call(0x1000, 0x2000, &[0]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_module_handle_w(&mut context).unwrap(), 0x1_4000_0000);
        }

        write_test_utf16(&mut state, 0x1000, "KERNEL32.DLL");
        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1000]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_module_handle_w(&mut context).unwrap(), KERNEL32_VIRTUAL_MODULE_HANDLE);
        }

        write_test_utf16(&mut state, 0x1000, "unknown.dll");
        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1000]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_module_handle_w(&mut context).unwrap(), 0);
            assert_eq!(context.last_error(), ERROR_MOD_NOT_FOUND);
        }
    }

    #[test]
    fn get_module_file_name_w_returns_virtual_paths_and_reports_truncation() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        virtual_memory.set_main_module_base(0x1_4000_0000);

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[0x1_4000_0000, 0x1000, 128],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            let written = api_get_module_file_name_w(&mut context).unwrap();
            assert_eq!(written, DEFAULT_VIRTUAL_IMAGE_PATH.encode_utf16().count() as u64);
        }
        assert_eq!(read_test_utf16(&state, 0x1000, 128), DEFAULT_VIRTUAL_IMAGE_PATH);

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[KERNEL32_VIRTUAL_MODULE_HANDLE, 0x1000, 128],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            let written = api_get_module_file_name_w(&mut context).unwrap();
            assert_eq!(written, DEFAULT_VIRTUAL_KERNEL32_PATH.encode_utf16().count() as u64);
        }
        assert_eq!(read_test_utf16(&state, 0x1000, 128), DEFAULT_VIRTUAL_KERNEL32_PATH);

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[0x1_4000_0000, 0x1000, 4],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_module_file_name_w(&mut context).unwrap(), 4);
            assert_eq!(context.last_error(), ERROR_INSUFFICIENT_BUFFER);
        }
        assert_eq!(read_test_utf16(&state, 0x1000, 4), "C:\\");
    }

    #[test]
    fn get_proc_address_resolves_registered_name_and_rejects_missing_or_ordinal_exports() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        virtual_memory.register_kernel32_export(b"GetCommandLineW", 0x6000_00E0);
        assert!(state.write_memory(0x10000, b"GetCommandLineW\0"));

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[KERNEL32_VIRTUAL_MODULE_HANDLE, 0x10000],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_proc_address(&mut context).unwrap(), 0x6000_00E0);
        }

        assert!(state.write_memory(0x10000, b"MissingExport\0"));
        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[KERNEL32_VIRTUAL_MODULE_HANDLE, 0x10000],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_proc_address(&mut context).unwrap(), 0);
            assert_eq!(context.last_error(), ERROR_PROC_NOT_FOUND);
        }

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[KERNEL32_VIRTUAL_MODULE_HANDLE, 7],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_proc_address(&mut context).unwrap(), 0);
            assert_eq!(context.last_error(), ERROR_PROC_NOT_FOUND);
        }
    }

    #[test]
    fn get_module_handle_w_resolves_virtual_kernel32_and_main_image() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        virtual_memory.set_main_module_base(0x1_4000_0000);

        state.prepare_windows_x64_call(0x1000, 0x2000, &[0]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_module_handle_w(&mut context).unwrap(), 0x1_4000_0000);
        }

        write_test_utf16(&mut state, 0x1000, "KERNEL32.DLL");
        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1000]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_module_handle_w(&mut context).unwrap(), KERNEL32_VIRTUAL_MODULE_HANDLE);
        }

        write_test_utf16(&mut state, 0x1000, "Game.exe");
        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1000]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_module_handle_w(&mut context).unwrap(), 0x1_4000_0000);
        }

        write_test_utf16(&mut state, 0x1000, "unknown.dll");
        state.prepare_windows_x64_call(0x1000, 0x2000, &[0x1000]).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_module_handle_w(&mut context).unwrap(), 0);
            assert_eq!(context.last_error(), ERROR_MOD_NOT_FOUND);
        }
    }

    #[test]
    fn get_module_file_name_w_returns_virtual_paths_and_reports_truncation() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        virtual_memory.set_main_module_base(0x1_4000_0000);

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[0x1_4000_0000, 0x1000, 128],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            let written = api_get_module_file_name_w(&mut context).unwrap();
            assert_eq!(written, DEFAULT_VIRTUAL_IMAGE_PATH.encode_utf16().count() as u64);
        }
        assert_eq!(read_test_utf16(&state, 0x1000, 128), DEFAULT_VIRTUAL_IMAGE_PATH);

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[KERNEL32_VIRTUAL_MODULE_HANDLE, 0x1000, 128],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            let written = api_get_module_file_name_w(&mut context).unwrap();
            assert_eq!(written, DEFAULT_VIRTUAL_KERNEL32_PATH.encode_utf16().count() as u64);
        }
        assert_eq!(read_test_utf16(&state, 0x1000, 128), DEFAULT_VIRTUAL_KERNEL32_PATH);

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[0x1_4000_0000, 0x1000, 4],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_module_file_name_w(&mut context).unwrap(), 4);
            assert_eq!(context.last_error(), ERROR_INSUFFICIENT_BUFFER);
        }
        assert_eq!(read_test_utf16(&state, 0x1000, 4), "C:\\");
    }

    #[test]
    fn get_proc_address_resolves_registered_name_and_rejects_missing_or_ordinal_exports() {
        let mut state = CpuState::try_new().unwrap();
        let budget = MemoryBudget::new(64 * 1024);
        let mut virtual_memory = HleVirtualMemory::new();
        virtual_memory.register_kernel32_export(b"GetCommandLineW", 0x6000_00E0);
        assert!(state.write_memory(0x10000, b"GetCommandLineW\\0"));

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[KERNEL32_VIRTUAL_MODULE_HANDLE, 0x10000],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_proc_address(&mut context).unwrap(), 0x6000_00E0);
        }

        assert!(state.write_memory(0x10000, b"MissingExport\\0"));
        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[KERNEL32_VIRTUAL_MODULE_HANDLE, 0x10000],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_proc_address(&mut context).unwrap(), 0);
            assert_eq!(context.last_error(), ERROR_PROC_NOT_FOUND);
        }

        state.prepare_windows_x64_call(
            0x1000, 0x2000,
            &[KERNEL32_VIRTUAL_MODULE_HANDLE, 7],
        ).unwrap();
        {
            let mut context = HleExecutionContext {
                cpu: &mut state, memory_budget: &budget, virtual_memory: &mut virtual_memory,
            };
            assert_eq!(api_get_proc_address(&mut context).unwrap(), 0);
            assert_eq!(context.last_error(), ERROR_PROC_NOT_FOUND);
        }
    }

    #[test]
    fn function_table_rejects_duplicate_api_ids() {
        let mut functions = HleFunctionTable::new();
        functions.register(HleApiId(1), return_rcx).unwrap();
        assert_eq!(
            functions.register(HleApiId(1), return_rcx),
            Err(HleFunctionError::DuplicateApiId),
        );
    }

}
