//! Bounded HLE import registry metadata. No host function execution is provided.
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
}
