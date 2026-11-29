//! Bounded HLE import registry metadata and guest-shim address resolution.
//! This module does not execute native host functions or emulate Windows APIs.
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
    CapacityExceeded,
}

impl std::fmt::Display for HleShimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::DuplicateApiId => "duplicate HLE shim API ID",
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
        if self.entries.len() >= MAX_HLE_ENTRIES {
            return Err(HleShimError::CapacityExceeded);
        }
        self.entries.insert(api_id, guest_address);
        Ok(())
    }

    pub fn resolve(&self, api_id: HleApiId) -> Option<u64> {
        self.entries.get(&api_id).copied()
    }

    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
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
}
