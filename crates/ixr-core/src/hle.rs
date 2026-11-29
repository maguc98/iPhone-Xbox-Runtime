//! Bounded HLE import registry metadata and guest-shim address resolution.
//! This module does not execute native host functions or emulate Windows APIs.
use ixr_cpu::{CpuError, CpuState, GuestCallHandler};
use ixr_loader::pe::{PeImportResolver, PeImportSymbol};
use std::collections::BTreeMap;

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


/// A host-side HLE implementation for one registered Windows API identity.
/// The callback reads Windows x64 integer arguments from CpuState and returns
/// the API's integer/pointer result; the dispatcher performs the guest RET.
pub type HleApiFunction = fn(&mut CpuState) -> Result<u64, CpuError>;

/// Stable IDs for the first deterministic kernel32 API subset.
pub const API_GET_CURRENT_PROCESS_ID: HleApiId = HleApiId(0x1000);
pub const API_GET_CURRENT_THREAD_ID: HleApiId = HleApiId(0x1001);
pub const API_GET_CURRENT_PROCESS: HleApiId = HleApiId(0x1002);
pub const API_GET_CURRENT_THREAD: HleApiId = HleApiId(0x1003);
pub const API_IS_DEBUGGER_PRESENT: HleApiId = HleApiId(0x1004);
pub const API_GET_CURRENT_PROCESSOR_NUMBER: HleApiId = HleApiId(0x1005);

/// One named export and its host implementation for a built-in HLE module.
#[derive(Clone, Copy)]
pub struct HleApiDefinition {
    pub name: &'static [u8],
    pub api_id: HleApiId,
    pub function: HleApiFunction,
}

fn api_get_current_process_id(_: &mut CpuState) -> Result<u64, CpuError> { Ok(1) }
fn api_get_current_thread_id(_: &mut CpuState) -> Result<u64, CpuError> { Ok(1) }
fn api_get_current_process(_: &mut CpuState) -> Result<u64, CpuError> { Ok(u64::MAX) }
fn api_get_current_thread(_: &mut CpuState) -> Result<u64, CpuError> { Ok(u64::MAX - 1) }
fn api_is_debugger_present(_: &mut CpuState) -> Result<u64, CpuError> { Ok(0) }
fn api_get_current_processor_number(_: &mut CpuState) -> Result<u64, CpuError> { Ok(0) }

/// Minimal, deterministic kernel32 surface for a single virtual process and
/// its initial thread. These APIs do not imply support for process creation,
/// multi-threading, debugger services, or real host process handles.
pub const fn kernel32_baseline_api_definitions() -> [HleApiDefinition; 6] {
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
}

impl<'a> HleCallDispatcher<'a> {
    pub fn new(shims: &'a HleShimTable, functions: &'a HleFunctionTable) -> Self {
        Self { shims, functions }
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
        let return_value = function(state)?;
        state.complete_guest_call(return_value)?;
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
    fn return_rcx(state: &mut CpuState) -> Result<u64, CpuError> {
        Ok(state.windows_x64_integer_argument(0).unwrap_or(0))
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
        let mut dispatcher = HleCallDispatcher::new(&shims, &functions);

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
        let mut dispatcher = HleCallDispatcher::new(&shims, &functions);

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
        ]);
        assert_eq!(definitions.map(|definition| definition.api_id), [
            API_GET_CURRENT_PROCESS_ID,
            API_GET_CURRENT_THREAD_ID,
            API_GET_CURRENT_PROCESS,
            API_GET_CURRENT_THREAD,
            API_IS_DEBUGGER_PRESENT,
            API_GET_CURRENT_PROCESSOR_NUMBER,
        ]);
    }

    #[test]
    fn kernel32_baseline_handlers_return_deterministic_virtual_values() {
        let definitions = kernel32_baseline_api_definitions();
        let mut state = CpuState::try_new().unwrap();
        let values = definitions.map(|definition| (definition.function)(&mut state).unwrap());
        assert_eq!(values, [1, 1, u64::MAX, u64::MAX - 1, 0, 0]);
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
