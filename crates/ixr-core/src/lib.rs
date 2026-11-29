//! IXR runtime lifecycle and bootstrap primitives.
//!
//! Bootstrap is deliberately conservative: it creates shared memory accounting
//! and the resource cache, validates CPU subsystem availability, and leaves the
//! platform graphics device to the iOS bridge. It is not a game loader.

pub mod hle;

use ixr_cpu::{
    execute_x86_64_mapped_in_place, execute_x86_64_mapped_in_place_with_handler,
    CpuError, CpuState,
};
use ixr_loader::{
    pe::{parse_pe32_plus, Pe32PlusImage, PeDataDirectory, PeError, PeImportError, PeImportResolutionError, PeImportResolutionReport, PeMapError},
    read_cached_range_scoped, read_decoded_range_cached_scoped, CachedDecodeError, CachedRead, DecodedRangeRead,
};
use ixr_memory::{GuestAddressSpace, GuestMemoryAccess, GuestMemoryError, GuestPageProtection, MemoryBudget, ReserveError};
use ixr_resource::chunks::{ChunkDescriptor, ChunkTable, ChunkTableError};
use ixr_resource::decompression::{DecompressionWorkspace, WorkspaceError};
use ixr_resource::stream::{PackageReader, StreamError};
use ixr_resource::package_v2::{DecodedRangeStats, PackageReaderV2, PackageV2Error};
use ixr_resource::ChunkCache;
use std::fs::File;
use std::path::Path;

const MAX_RUNTIME_V2_CHUNK_TABLES: usize = 32;
const DEFAULT_GUEST_CODE_BASE: u64 = 0x4000_0000;
const DEFAULT_GUEST_CODE_SIZE: usize = MAX_GUEST_PROGRAM_BYTES;
const DEFAULT_GUEST_DATA_BASE: u64 = 0;
const DEFAULT_GUEST_DATA_SIZE: usize = 1024 * 1024;
const DEFAULT_GUEST_STACK_BASE: u64 = 0x7000_0000;
const DEFAULT_GUEST_STACK_SIZE: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeState {
    Created,
    Initializing,
    Ready,
    Running,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeSubsystem {
    Memory,
    Resources,
    Cpu,
    Graphics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeConfig {
    pub memory_budget_bytes: usize,
    pub resource_cache_bytes: usize,
}

impl RuntimeConfig {
    pub const fn conservative_mobile() -> Self {
        Self {
            memory_budget_bytes: 512 * 1024 * 1024,
            resource_cache_bytes: 64 * 1024 * 1024,
        }
    }

    pub fn validate(self) -> Result<(), RuntimeError> {
        if self.memory_budget_bytes == 0 {
            return Err(RuntimeError::InvalidConfig("memory budget must be non-zero"));
        }
        if self.resource_cache_bytes > self.memory_budget_bytes {
            return Err(RuntimeError::InvalidConfig("resource cache exceeds total memory budget"));
        }
        Ok(())
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self { Self::conservative_mobile() }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    InvalidConfig(&'static str),
    InvalidTransition { from: RuntimeState, to: RuntimeState },
    GraphicsNotReady,
    ResourceStream(StreamError),
    PackageV2(PackageV2Error),
    Cpu(CpuError),
    MemoryBudget(ReserveError),
    GuestProgramTooLarge { bytes: u64, maximum: usize },
    AllocationFailed { bytes: usize },
    PackageIndexOutOfBounds { index: usize },
    ChunkTable(ChunkTableError),
    Workspace(WorkspaceError),
    Loader(CachedDecodeError),
    ChunkTableIndexOutOfBounds { index: usize },
    ChunkTablePackageMismatch { table_index: usize, package_index: usize },
    GuestMemory(GuestMemoryError),
    Rpf9Archive(ixr_loader::rpf9::Rpf9ArchiveError),
    Rpf9ArchiveIndexOutOfBounds { index: usize },
    GuestMemoryAlreadyAllocated,
    PeImage(PeError),
    PeImports(PeImportError),
    PeMapping(PeMapError),
    PeImportResolution(RuntimePeImportError),
    HleRegistry(hle::HleRegistryError),
    HleShimTable(hle::HleShimError),
    HleFunctionTable(hle::HleFunctionError),
    HleShimRegionOverlap { address: u64, size: usize },
    PeImageTooLarge { bytes: u32 },
}

impl core::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "invalid runtime config: {message}"),
            Self::InvalidTransition { from, to } => write!(f, "invalid runtime transition: {from:?} -> {to:?}"),
            Self::GraphicsNotReady => f.write_str("graphics subsystem is not ready"),
            Self::ResourceStream(error) => write!(f, "resource package error: {error}"),
            Self::PackageV2(error) => write!(f, "IXRP v2 asset package error: {error}"),
            Self::Cpu(error) => write!(f, "guest CPU execution failed: {error}"),
            Self::MemoryBudget(error) => write!(f, "guest execution exceeds runtime memory budget: {error}"),
            Self::GuestProgramTooLarge { bytes, maximum } => write!(f, "guest program is {bytes} bytes; maximum is {maximum}"),
            Self::AllocationFailed { bytes } => write!(f, "could not allocate {bytes} bytes for guest execution"),
            Self::PackageIndexOutOfBounds { index } => write!(f, "runtime package index {index} does not exist"),
            Self::ChunkTable(error) => write!(f, "invalid resource chunk table: {error}"),
            Self::Workspace(error) => write!(f, "resource workspace initialization failed: {error}"),
            Self::Loader(error) => write!(f, "resource chunk loading failed: {error:?}"),
            Self::ChunkTableIndexOutOfBounds { index } => write!(f, "runtime chunk table index {index} does not exist"),
            Self::ChunkTablePackageMismatch { table_index, package_index } => write!(f, "chunk table {table_index} does not belong to package {package_index}"),
            Self::GuestMemory(error) => write!(f, "guest address-space allocation failed: {error}"),
            Self::Rpf9Archive(error) => write!(f, "RPF9 archive operation failed: {error}"),
            Self::Rpf9ArchiveIndexOutOfBounds { index } => write!(f, "RPF9 archive index {index} does not exist"),
            Self::GuestMemoryAlreadyAllocated => f.write_str("runtime guest address space is already allocated"),
            Self::PeImage(error) => write!(f, "invalid PE32+ guest image: {error:?}"),
            Self::PeImports(error) => write!(f, "invalid PE32+ import table: {error:?}"),
            Self::PeMapping(error) => write!(f, "PE32+ guest image mapping failed: {error:?}"),
            Self::PeImportResolution(error) => write!(f, "PE32+ HLE import setup failed: {error}"),
            Self::HleRegistry(error) => write!(f, "HLE API registration failed: {error}"),
            Self::HleShimTable(error) => write!(f, "HLE shim registration failed: {error}"),
            Self::HleFunctionTable(error) => write!(f, "HLE function registration failed: {error}"),
            Self::HleShimRegionOverlap { address, size } => write!(f, "HLE shim region {address:#x}+{size:#x} overlaps existing guest memory"),
            Self::PeImageTooLarge { bytes } => write!(f, "PE32+ image size {bytes} cannot fit this host address space"),
        }
    }
}

impl std::error::Error for RuntimeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeHleError {
    GuestMemoryUnavailable,
    ShimAddressNotExecutable { address: u64 },
    ShimTable(hle::HleShimError),
    FunctionTable(hle::HleFunctionError),
}

impl core::fmt::Display for RuntimeHleError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::GuestMemoryUnavailable => f.write_str("guest memory is not available"),
            Self::ShimAddressNotExecutable { address } =>
                write!(f, "HLE shim address {address:#x} is not executable guest memory"),
            Self::ShimTable(error) => write!(f, "HLE shim registration failed: {error}"),
            Self::FunctionTable(error) => write!(f, "HLE function registration failed: {error}"),
        }
    }
}
impl std::error::Error for RuntimeHleError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimePeImportError {
    InvalidImage(PeError),
    GuestMemoryUnavailable,
    Resolution(PeImportResolutionError),
}

impl core::fmt::Display for RuntimePeImportError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidImage(error) => write!(f, "invalid PE32+ image: {error:?}"),
            Self::GuestMemoryUnavailable => f.write_str("guest memory is not available for PE import resolution"),
            Self::Resolution(error) => write!(f, "PE import resolution failed: {error}"),
        }
    }
}
impl std::error::Error for RuntimePeImportError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeStatus {
    pub state: RuntimeState,
    pub memory_ready: bool,
    pub resources_ready: bool,
    pub cpu_ready: bool,
    pub graphics_ready: bool,
}

impl RuntimeStatus {
    pub const fn new() -> Self {
        Self {
            state: RuntimeState::Created,
            memory_ready: false,
            resources_ready: false,
            cpu_ready: false,
            graphics_ready: false,
        }
    }

    pub fn transition(&mut self, next: RuntimeState) -> Result<(), RuntimeError> {
        let allowed = matches!(
            (self.state, next),
            (RuntimeState::Created, RuntimeState::Initializing)
                | (RuntimeState::Initializing, RuntimeState::Ready)
                | (RuntimeState::Initializing, RuntimeState::Failed)
                | (RuntimeState::Ready, RuntimeState::Running)
                | (RuntimeState::Ready, RuntimeState::Stopped)
                | (RuntimeState::Running, RuntimeState::Stopped)
                | (RuntimeState::Failed, RuntimeState::Stopped)
        );
        if !allowed {
            return Err(RuntimeError::InvalidTransition { from: self.state, to: next });
        }
        self.state = next;
        Ok(())
    }
}

impl Default for RuntimeStatus {
    fn default() -> Self { Self::new() }
}

/// Maximum raw guest program size accepted by the current interpreter bridge.
/// This is a conservative validation cap, not a device-measured performance limit.
pub const MAX_GUEST_PROGRAM_BYTES: usize = 64 * 1024;

/// Summary returned after a bounded x86-64 guest program reaches RET.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestExecutionReport {
    pub resource_id: ixr_resource::ResourceId,
    pub program_bytes: usize,
    pub final_instruction_pointer: u64,
    pub rax: u64,
}

/// Metadata for a PE32+ image copied into Runtime-owned Guest Memory.
/// Import resolution and guest code execution remain separate stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pe32PlusLoadReport {
    /// Preferred ImageBase from the PE optional header.
    pub image_base: u64,
    /// Actual guest virtual address used for this mapping.
    pub mapped_base: u64,
    pub image_size: usize,
    pub entry_point_rva: u32,
    pub section_count: usize,
    pub import_directory: Option<PeDataDirectory>,
    pub import_module_count: usize,
    pub relocations_applied: u32,
    pub absolute_relocations_skipped: u32,
}

/// Result of mapping a PE32+ image and executing its bounded entry-point code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeExecutionReport {
    pub load: Pe32PlusLoadReport,
    pub entry_point: u64,
    pub executable_bytes: usize,
    pub final_instruction_pointer: u64,
    pub rax: u64,
}

#[derive(Debug)]
struct RuntimeChunkTable {
    package_index: usize,
    table: ChunkTable,
}

#[derive(Debug)]
struct RuntimeChunkTableV2 {
    package_index: usize,
    resource_id: ixr_resource::ResourceId,
    table: ChunkTable,
}

#[derive(Debug)]
struct RuntimeRpf9Archive {
    reader: ixr_loader::rpf9::Rpf9ArchiveReader<File>,
    _header_reservation: ixr_memory::MemoryReservation,
}

/// Bootstrap-owned state. Platform graphics ownership is added by the iOS layer.
#[derive(Debug)]
pub struct Runtime {
    config: RuntimeConfig,
    status: RuntimeStatus,
    memory_budget: Option<MemoryBudget>,
    resource_cache: Option<ChunkCache>,
    packages: Vec<PackageReader<File>>,
    packages_v2: Vec<PackageReaderV2<File>>,
    rpf9_archives: Vec<RuntimeRpf9Archive>,
    chunk_tables: Vec<RuntimeChunkTable>,
    chunk_tables_v2: Vec<RuntimeChunkTableV2>,
    guest_memory: Option<GuestAddressSpace>,
    hle_registry: hle::HleRegistry,
    hle_shims: hle::HleShimTable,
    hle_functions: hle::HleFunctionTable,
    hle_virtual_memory: hle::HleVirtualMemory,
}

fn section_end(section: &ixr_loader::pe::PeSection) -> u64 {
    section.virtual_end()
}

impl Runtime {
    pub const fn new(config: RuntimeConfig) -> Self {
        Self {
            config,
            status: RuntimeStatus::new(),
            memory_budget: None,
            resource_cache: None,
            packages: Vec::new(),
            packages_v2: Vec::new(),
            rpf9_archives: Vec::new(),
            chunk_tables: Vec::new(),
            chunk_tables_v2: Vec::new(),
            guest_memory: None,
            hle_registry: hle::HleRegistry::new(),
            hle_shims: hle::HleShimTable::new(),
            hle_functions: hle::HleFunctionTable::new(),
            hle_virtual_memory: hle::HleVirtualMemory::new(),
        }
    }

    pub fn status(&self) -> RuntimeStatus { self.status }

    pub fn config(&self) -> RuntimeConfig { self.config }

    pub fn memory_budget(&self) -> Option<&MemoryBudget> { self.memory_budget.as_ref() }

    /// Allocates one persistent Runtime-owned linear guest address-space region.
    /// The allocation is budget-reserved and remains alive until stop().
    pub fn allocate_guest_memory(
        &mut self,
        base_address: u64,
        size: usize,
    ) -> Result<(), RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state, to: RuntimeState::Ready,
            });
        }
        if self.guest_memory.as_ref().is_some_and(|space| !space.is_empty()) {
            return Err(RuntimeError::GuestMemoryAlreadyAllocated);
        }
        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state, to: RuntimeState::Ready,
        })?;
        let mut space = self.guest_memory.take().unwrap_or_else(GuestAddressSpace::new);
        if let Err(error) = space.map_region(budget, base_address, size) {
            if !space.is_empty() {
                self.guest_memory = Some(space);
            }
            return Err(RuntimeError::GuestMemory(error));
        }
        self.guest_memory = Some(space);
        Ok(())
    }

    pub fn guest_memory(&self) -> Option<&GuestAddressSpace> { self.guest_memory.as_ref() }
    pub fn guest_memory_mut(&mut self) -> Option<&mut GuestAddressSpace> { self.guest_memory.as_mut() }

    /// Runtime-owned import metadata registry. Entries are IDs only; host API
    /// behavior is not implemented by registering an import.
    pub fn hle_registry(&self) -> &hle::HleRegistry { &self.hle_registry }
    pub fn hle_registry_mut(&mut self) -> &mut hle::HleRegistry { &mut self.hle_registry }

    /// Maps an HLE API ID to an already-mapped executable guest shim.
    /// The address is checked against the current guest page protections.
    pub fn register_hle_shim(
        &mut self,
        api_id: hle::HleApiId,
        guest_address: u64,
    ) -> Result<(), RuntimeHleError> {
        let memory = self.guest_memory.as_ref().ok_or(RuntimeHleError::GuestMemoryUnavailable)?;
        if memory.check_access(guest_address, 1, GuestMemoryAccess::Execute).is_err() {
            return Err(RuntimeHleError::ShimAddressNotExecutable { address: guest_address });
        }
        self.hle_shims.register(api_id, guest_address)
            .map_err(RuntimeHleError::ShimTable)
    }

    pub fn hle_shims(&self) -> &hle::HleShimTable { &self.hle_shims }

    /// Registers the host implementation for a previously identified HLE API.
    pub fn register_hle_function(
        &mut self,
        api_id: hle::HleApiId,
        function: hle::HleApiFunction,
    ) -> Result<(), RuntimeHleError> {
        self.hle_functions.register(api_id, function)
            .map_err(RuntimeHleError::FunctionTable)
    }

    pub fn hle_functions(&self) -> &hle::HleFunctionTable { &self.hle_functions }

    /// Installs a small deterministic kernel32.dll API baseline and its
    /// executable guest RET shims in a dedicated guest page. Existing guest
    /// mappings are never overwritten; a collision fails without partial setup.
    pub fn install_kernel32_baseline_hle(&mut self) -> Result<usize, RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Ready,
            });
        }

        const SHIM_BASE: u64 = 0x6000_0000;
        const SHIM_REGION_SIZE: usize = 0x1000;
        const SHIM_SLOT_STRIDE: u64 = 0x10;
        const FIRST_SHIM_OFFSET: u64 = 0x10;

        let definitions = hle::kernel32_baseline_api_definitions();
        let mut registry = self.hle_registry.clone();
        let mut shims = self.hle_shims.clone();
        let mut functions = self.hle_functions.clone();

        for (index, definition) in definitions.iter().enumerate() {
            registry.register_name(b"kernel32.dll", definition.name, definition.api_id)
                .map_err(RuntimeError::HleRegistry)?;
            shims.register(
                definition.api_id,
                SHIM_BASE + FIRST_SHIM_OFFSET + index as u64 * SHIM_SLOT_STRIDE,
            ).map_err(RuntimeError::HleShimTable)?;
            functions.register(definition.api_id, definition.function)
                .map_err(RuntimeError::HleFunctionTable)?;
        }

        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state,
            to: RuntimeState::Ready,
        })?.clone();
        let mut memory = self.guest_memory.take().unwrap_or_else(GuestAddressSpace::new);
        if memory.overlaps(SHIM_BASE, SHIM_REGION_SIZE) {
            self.guest_memory = Some(memory);
            return Err(RuntimeError::HleShimRegionOverlap {
                address: SHIM_BASE,
                size: SHIM_REGION_SIZE,
            });
        }
        if let Err(error) = memory.map_region(&budget, SHIM_BASE, SHIM_REGION_SIZE) {
            self.guest_memory = Some(memory);
            return Err(RuntimeError::GuestMemory(error));
        }

        for index in 0..definitions.len() {
            let address = SHIM_BASE + FIRST_SHIM_OFFSET + index as u64 * SHIM_SLOT_STRIDE;
            if let Err(error) = memory.write(address, &[0xC3]) {
                memory.unmap_region(SHIM_BASE, SHIM_REGION_SIZE);
                self.guest_memory = Some(memory);
                return Err(RuntimeError::GuestMemory(error));
            }
        }
        if let Err(error) = memory.protect_range(
            SHIM_BASE,
            SHIM_REGION_SIZE,
            GuestPageProtection::READ_EXECUTE,
        ) {
            memory.unmap_region(SHIM_BASE, SHIM_REGION_SIZE);
            self.guest_memory = Some(memory);
            return Err(RuntimeError::GuestMemory(error));
        }

        self.guest_memory = Some(memory);
        self.hle_registry = registry;
        self.hle_shims = shims;
        self.hle_functions = functions;
        for definition in definitions.iter() {
            let guest_address = self.hle_registry
                .resolve_name(b"kernel32.dll", definition.name)
                .map_err(RuntimeError::HleRegistry)?
                .and_then(|api_id| self.hle_shims.resolve(api_id))
                .unwrap_or(0);
            if guest_address != 0 {
                self.hle_virtual_memory.register_kernel32_export(
                    definition.name,
                    guest_address,
                );
            }
        }
        Ok(definitions.len())
    }

    /// Resolves a mapped PE32+ image's imports through the Runtime-owned HLE
    /// registry and shim table. IAT patching remains transactional. This only
    /// installs guest function pointers; it does not execute or emulate host APIs.
    pub fn resolve_pe32_plus_imports(
        &mut self,
        image_bytes: &[u8],
        load_base: u64,
    ) -> Result<PeImportResolutionReport, RuntimePeImportError> {
        let image = parse_pe32_plus(image_bytes).map_err(RuntimePeImportError::InvalidImage)?;
        let resolver = hle::HleImportResolver::new(&self.hle_registry, &self.hle_shims);
        let memory = self.guest_memory.as_mut()
            .ok_or(RuntimePeImportError::GuestMemoryUnavailable)?;
        image.resolve_imports_into(memory, load_base, &resolver)
            .map_err(RuntimePeImportError::Resolution)
    }

    /// Validates and maps one AMD64 PE32+ image at its preferred ImageBase.
    pub fn load_pe32_plus(&mut self, bytes: &[u8]) -> Result<Pe32PlusLoadReport, RuntimeError> {
        let image = parse_pe32_plus(bytes).map_err(RuntimeError::PeImage)?;
        let load_base = image.image_base;
        self.load_parsed_pe32_plus(image, load_base)
    }

    /// Validates and maps an AMD64 PE32+ image at an explicitly chosen guest base.
    /// When this differs from ImageBase, the loader requires and applies DIR64
    /// base relocations. Imports are only surfaced as directory metadata here.
    pub fn load_pe32_plus_at(
        &mut self,
        bytes: &[u8],
        load_base: u64,
    ) -> Result<Pe32PlusLoadReport, RuntimeError> {
        let image = parse_pe32_plus(bytes).map_err(RuntimeError::PeImage)?;
        self.load_parsed_pe32_plus(image, load_base)
    }

    /// Maps a PE32+ image, resolves its imports through the registered HLE
    /// shim table, and executes its bounded entry-point code. Calls reaching
    /// those shim addresses are dispatched to registered HLE functions.
    /// This is still not a complete Windows process environment.
    pub fn load_and_execute_pe32_plus(
        &mut self,
        bytes: &[u8],
        max_steps: usize,
    ) -> Result<PeExecutionReport, RuntimeError> {
        if self.status.state != RuntimeState::Running {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Running,
            });
        }

        let image = parse_pe32_plus(bytes).map_err(RuntimeError::PeImage)?;
        let entry_point_rva = image.entry_point_rva;
        if entry_point_rva == 0 {
            return Err(RuntimeError::PeImage(PeError::InvalidEntryPoint {
                address: entry_point_rva,
            }));
        }
        let entry_section = image.sections.iter().find(|section| {
            section.is_executable()
                && u64::from(entry_point_rva) >= u64::from(section.virtual_address)
                && u64::from(entry_point_rva) < section.virtual_end()
        }).ok_or(RuntimeError::PeImage(PeError::InvalidEntryPoint {
            address: entry_point_rva,
        }))?;
        let executable_bytes = usize::try_from(
            section_end(entry_section) - u64::from(entry_point_rva),
        ).map_err(|_| RuntimeError::PeImage(PeError::InvalidEntryPoint {
            address: entry_point_rva,
        }))?;
        if executable_bytes == 0 {
            return Err(RuntimeError::PeImage(PeError::InvalidEntryPoint {
                address: entry_point_rva,
            }));
        }

        let load_base = image.image_base;
        let load = self.load_parsed_pe32_plus(image, load_base)?;
        if load.import_module_count > 0 {
            self.resolve_pe32_plus_imports(bytes, load_base)
                .map_err(RuntimeError::PeImportResolution)?;
        }
        self.hle_virtual_memory.set_main_module_base(load.mapped_base);
        let entry_point = load.mapped_base.checked_add(u64::from(entry_point_rva))
            .ok_or(RuntimeError::PeImage(PeError::InvalidEntryPoint {
                address: entry_point_rva,
            }))?;

        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state,
            to: RuntimeState::Running,
        })?.clone();
        let mut address_space = self.guest_memory.take()
            .unwrap_or_else(GuestAddressSpace::new);

        for (base, size) in [
            (DEFAULT_GUEST_DATA_BASE, DEFAULT_GUEST_DATA_SIZE),
            (DEFAULT_GUEST_STACK_BASE, DEFAULT_GUEST_STACK_SIZE),
        ] {
            if address_space.contains(base, size) {
                continue;
            }
            if address_space.overlaps(base, size) {
                self.guest_memory = Some(address_space);
                return Err(RuntimeError::GuestMemory(GuestMemoryError::RegionOverlap {
                    address: base,
                    size,
                }));
            }
            if let Err(error) = address_space.map_region(&budget, base, size) {
                self.guest_memory = Some(address_space);
                return Err(RuntimeError::GuestMemory(error));
            }
        }

        let stack_top = DEFAULT_GUEST_STACK_BASE + DEFAULT_GUEST_STACK_SIZE as u64;
        let mut state = match CpuState::try_with_address_space(address_space, stack_top) {
            Ok(state) => state,
            Err(error) => return Err(RuntimeError::Cpu(error)),
        };
        let mut dispatcher = hle::HleCallDispatcher::new(
            &self.hle_shims,
            &self.hle_functions,
            &budget,
            &mut self.hle_virtual_memory,
        );
        let execution = execute_x86_64_mapped_in_place_with_handler(
            entry_point,
            executable_bytes,
            &mut state,
            max_steps,
            &mut dispatcher,
        );
        let report = PeExecutionReport {
            load,
            entry_point,
            executable_bytes,
            final_instruction_pointer: state.instruction_pointer(),
            rax: state.rax(),
        };
        self.guest_memory = Some(state.into_address_space());
        execution.map_err(RuntimeError::Cpu)?;
        Ok(report)
    }

    fn load_parsed_pe32_plus(
        &mut self,
        image: Pe32PlusImage<'_>,
        load_base: u64,
    ) -> Result<Pe32PlusLoadReport, RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Ready,
            });
        }

        let image_size = usize::try_from(image.size_of_image)
            .map_err(|_| RuntimeError::PeImageTooLarge { bytes: image.size_of_image })?;
        // Inspect the import graph before reserving or modifying guest memory.
        let import_module_count = image.parse_imports()
            .map_err(RuntimeError::PeImports)?.len();
        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state,
            to: RuntimeState::Ready,
        })?.clone();
        let mut address_space = self.guest_memory.take().unwrap_or_else(GuestAddressSpace::new);
        if address_space.overlaps(load_base, image_size) {
            self.guest_memory = if address_space.is_empty() { None } else { Some(address_space) };
            return Err(RuntimeError::GuestMemory(GuestMemoryError::RegionOverlap {
                address: load_base,
                size: image_size,
            }));
        }
        if let Err(error) = address_space.map_region(&budget, load_base, image_size) {
            self.guest_memory = if address_space.is_empty() { None } else { Some(address_space) };
            return Err(RuntimeError::GuestMemory(error));
        }
        let mapping_result = match address_space.region_mut(load_base, image_size) {
            Some(memory) => image.map_into_at(memory).map_err(RuntimeError::PeMapping),
            None => Err(RuntimeError::GuestMemoryAlreadyAllocated),
        };
        let relocation_report = match mapping_result {
            Ok(report) => report,
            Err(error) => {
                // The PE mapping is transactional with respect to the shared
                // address space: discard only the newly added image region.
                address_space.unmap_region(load_base, image_size);
                self.guest_memory = if address_space.is_empty() { None } else { Some(address_space) };
                return Err(error);
            }
        };
        self.guest_memory = Some(address_space);

        Ok(Pe32PlusLoadReport {
            image_base: image.image_base,
            mapped_base: load_base,
            image_size,
            entry_point_rva: image.entry_point_rva,
            section_count: image.sections.len(),
            import_directory: image.import_directory(),
            import_module_count,
            relocations_applied: relocation_report.applied,
            absolute_relocations_skipped: relocation_report.skipped_absolute,
        })
    }

    pub fn resource_cache(&self) -> Option<&ChunkCache> { self.resource_cache.as_ref() }

    /// Number of file-backed resource packages currently owned by the runtime.
    pub fn package_count(&self) -> usize { self.packages.len() }

    /// Opens a package and charges its metadata index to the runtime memory budget.
    /// Packages are owned by Runtime and released during stop().
    pub fn open_package(&mut self, path: impl AsRef<Path>) -> Result<usize, RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Ready,
            });
        }
        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state,
            to: RuntimeState::Ready,
        })?;
        let package = PackageReader::open_with_budget(path, budget)
            .map_err(RuntimeError::ResourceStream)?;
        self.packages.push(package);
        Ok(self.packages.len() - 1)
    }


    /// Opens a read-only RPF9 archive. Only the fixed 64-byte header is read
    /// during open; the remainder stays file-backed and is accessed through
    /// caller-sized buffers. No disputed TOC field is interpreted.
    pub fn open_rpf9_archive(
        &mut self,
        path: impl AsRef<Path>,
    ) -> Result<usize, RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Ready,
            });
        }
        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state,
            to: RuntimeState::Ready,
        })?.clone();
        let header_reservation = budget.try_reserve(ixr_loader::rpf9::RPF9_HEADER_SIZE)
            .map_err(RuntimeError::MemoryBudget)?;
        let reader = ixr_loader::rpf9::Rpf9ArchiveReader::<File>::open(path)
            .map_err(RuntimeError::Rpf9Archive)?;

        self.rpf9_archives.push(RuntimeRpf9Archive {
            reader,
            _header_reservation: header_reservation,
        });
        Ok(self.rpf9_archives.len() - 1)
    }

    pub fn rpf9_archive_count(&self) -> usize { self.rpf9_archives.len() }

    pub fn rpf9_archive_header(
        &self,
        index: usize,
    ) -> Option<&ixr_loader::rpf9::Rpf9Header> {
        self.rpf9_archives.get(index).map(|archive| archive.reader.header())
    }

    pub fn rpf9_archive_regions(
        &self,
        index: usize,
    ) -> Option<ixr_loader::rpf9::Rpf9RegionMap> {
        self.rpf9_archives.get(index).map(|archive| archive.reader.regions())
    }

    /// Reads a bounded range from the unclassified post-header bytes. This is
    /// raw file I/O only; it does not imply TOC parsing or resource decoding.
    pub fn read_rpf9_opaque_range(
        &mut self,
        index: usize,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, RuntimeError> {
        let archive = self.rpf9_archives.get_mut(index)
            .ok_or(RuntimeError::Rpf9ArchiveIndexOutOfBounds { index })?;
        archive.reader.read_opaque_range(offset, output)
            .map_err(RuntimeError::Rpf9Archive)
    }

    /// Number of embedded-index IXRP v2 asset packages owned by Runtime.
    pub fn package_v2_count(&self) -> usize { self.packages_v2.len() }

    /// Number of retained IXCT tables in the bounded v2 metadata LRU.
    pub fn cached_v2_chunk_table_count(&self) -> usize { self.chunk_tables_v2.len() }

    /// Bytes reserved by the retained v2 chunk-table descriptors.
    pub fn cached_v2_chunk_table_reserved_bytes(&self) -> usize {
        self.chunk_tables_v2.iter().map(|entry| entry.table.reserved_bytes()).sum()
    }

    /// Opens a versioned IXRP v2 asset package and charges its index to the
    /// Runtime-wide memory budget. The package is released by stop().
    pub fn open_package_v2(&mut self, path: impl AsRef<Path>) -> Result<usize, RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Ready,
            });
        }
        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state,
            to: RuntimeState::Ready,
        })?;
        let package = PackageReaderV2::open_with_budget(path, budget)
            .map_err(RuntimeError::PackageV2)?;
        self.packages_v2.push(package);
        Ok(self.packages_v2.len() - 1)
    }

    /// Reads a decoded resource range from IXRP v2 using a bounded LRU for
    /// parsed IXCT tables and the shared decoded-chunk cache. Temporary decode
    /// workspace is still released after each request.
    pub fn read_decoded_resource_range_v2(
        &mut self,
        package_index: usize,
        resource_id: ixr_resource::ResourceId,
        decoded_offset: u64,
        output: &mut [u8],
    ) -> Result<DecodedRangeStats, RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Ready,
            });
        }
        if package_index >= self.packages_v2.len() {
            return Err(RuntimeError::PackageIndexOutOfBounds { index: package_index });
        }

        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state,
            to: RuntimeState::Ready,
        })?.clone();

        // Keep recently used parsed tables alive so repeated range reads do not
        // seek, allocate, and parse the serialized IXCT metadata on every call.
        if let Some(position) = self.chunk_tables_v2.iter().position(|entry| {
            entry.package_index == package_index && entry.resource_id == resource_id
        }) {
            let entry = self.chunk_tables_v2.remove(position);
            self.chunk_tables_v2.push(entry);
        } else {
            let table = self.packages_v2.get_mut(package_index)
                .ok_or(RuntimeError::PackageIndexOutOfBounds { index: package_index })?
                .load_chunk_table(resource_id, &budget)
                .map_err(RuntimeError::PackageV2)?;
            if self.chunk_tables_v2.len() >= MAX_RUNTIME_V2_CHUNK_TABLES {
                self.chunk_tables_v2.remove(0);
            }
            self.chunk_tables_v2.push(RuntimeChunkTableV2 {
                package_index,
                resource_id,
                table,
            });
        }

        let table = self.chunk_tables_v2.iter()
            .find(|entry| entry.package_index == package_index && entry.resource_id == resource_id)
            .map(|entry| &entry.table)
            .ok_or(RuntimeError::PackageIndexOutOfBounds { index: package_index })?;
        let mut workspace = DecompressionWorkspace::try_new(
            &budget,
            table.max_compressed_chunk_size(),
            table.max_decoded_chunk_size(),
        ).map_err(RuntimeError::Workspace)?;

        let reader = self.packages_v2.get_mut(package_index)
            .ok_or(RuntimeError::PackageIndexOutOfBounds { index: package_index })?;
        let cache = self.resource_cache.as_mut().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state,
            to: RuntimeState::Ready,
        })?;

        reader.read_decoded_range_cached(
            table,
            decoded_offset,
            output,
            &mut workspace,
            cache,
            package_index as u64,
        ).map_err(RuntimeError::PackageV2)
    }

    /// Mutable access to a runtime-owned package reader for bounded chunk reads.
    pub fn package_reader_mut(&mut self, index: usize) -> Option<&mut PackageReader<File>> {
        self.packages.get_mut(index)
    }

    /// Reads a raw package-relative range through the Runtime-owned shared cache.
    /// Package index is used as a stable cache namespace so equal resource IDs
    /// and offsets in separate packages cannot return one another's bytes.
    pub fn read_resource_range(
        &mut self,
        package_index: usize,
        resource_id: ixr_resource::ResourceId,
        relative_offset: u64,
        output: &mut [u8],
    ) -> Result<CachedRead, RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Ready,
            });
        }
        let reader = self.packages.get_mut(package_index)
            .ok_or(RuntimeError::PackageIndexOutOfBounds { index: package_index })?;
        let cache = self.resource_cache.as_mut().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state,
            to: RuntimeState::Ready,
        })?;
        read_cached_range_scoped(
            reader,
            cache,
            package_index as u64,
            resource_id,
            relative_offset,
            output,
        )
        .map_err(RuntimeError::ResourceStream)
    }

    pub fn chunk_table_count(&self) -> usize { self.chunk_tables.len() }

    /// Validates and registers in-memory chunk metadata for a resource in an
    /// already-open package. The table's descriptor allocation is reserved
    /// against the same Runtime-wide memory budget as the package and cache.
    pub fn register_chunk_table(
        &mut self,
        package_index: usize,
        resource_id: ixr_resource::ResourceId,
        decoded_size: u64,
        descriptors: &[ChunkDescriptor],
    ) -> Result<usize, RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state, to: RuntimeState::Ready,
            });
        }
        let package = self.packages.get(package_index)
            .ok_or(RuntimeError::PackageIndexOutOfBounds { index: package_index })?;
        let entry = package.entry(resource_id).map_err(RuntimeError::ResourceStream)?;
        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state, to: RuntimeState::Ready,
        })?;
        let table = ChunkTable::try_new(budget, resource_id, entry.size, decoded_size, descriptors)
            .map_err(RuntimeError::ChunkTable)?;
        self.chunk_tables.push(RuntimeChunkTable { package_index, table });
        Ok(self.chunk_tables.len() - 1)
    }

    /// Loads an arbitrary decoded range through the Runtime-owned package,
    /// chunk table, fixed workspace, and shared LRU cache.
    pub fn load_decoded_range(
        &mut self,
        package_index: usize,
        table_index: usize,
        decoded_offset: u64,
        output: &mut [u8],
    ) -> Result<DecodedRangeRead, RuntimeError> {
        if !matches!(self.status.state, RuntimeState::Ready | RuntimeState::Running) {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state, to: RuntimeState::Ready,
            });
        }
        let runtime_table = self.chunk_tables.get(table_index)
            .ok_or(RuntimeError::ChunkTableIndexOutOfBounds { index: table_index })?;
        if runtime_table.package_index != package_index {
            return Err(RuntimeError::ChunkTablePackageMismatch { table_index, package_index });
        }
        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state, to: RuntimeState::Ready,
        })?.clone();
        let mut workspace = DecompressionWorkspace::try_new(
            &budget,
            runtime_table.table.max_compressed_chunk_size(),
            runtime_table.table.max_decoded_chunk_size(),
        ).map_err(RuntimeError::Workspace)?;
        let reader = self.packages.get_mut(package_index)
            .ok_or(RuntimeError::PackageIndexOutOfBounds { index: package_index })?;
        let cache = self.resource_cache.as_mut().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state, to: RuntimeState::Ready,
        })?;
        read_decoded_range_cached_scoped(
            reader, cache, package_index as u64, &runtime_table.table,
            decoded_offset, &mut workspace, output,
        ).map_err(RuntimeError::Loader)
    }

    /// Executes a raw x86-64 validation program stored as one IXRP resource.
    /// This is a bounded interpreter probe, not a Windows process loader.
    /// Code and default guest-memory bytes are reserved before allocation.
    pub fn execute_x86_64_resource(
        &mut self,
        package_index: usize,
        resource_id: ixr_resource::ResourceId,
        max_steps: usize,
    ) -> Result<GuestExecutionReport, RuntimeError> {
        if self.status.state != RuntimeState::Running {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state, to: RuntimeState::Running,
            });
        }

        let budget = self.memory_budget.as_ref().ok_or(RuntimeError::InvalidTransition {
            from: self.status.state, to: RuntimeState::Running,
        })?.clone();
        let package = self.packages.get(package_index)
            .ok_or(RuntimeError::PackageIndexOutOfBounds { index: package_index })?;
        let entry = package.entry(resource_id).map_err(RuntimeError::ResourceStream)?;
        if entry.size > MAX_GUEST_PROGRAM_BYTES as u64 {
            return Err(RuntimeError::GuestProgramTooLarge {
                bytes: entry.size, maximum: MAX_GUEST_PROGRAM_BYTES,
            });
        }

        let program_bytes = usize::try_from(entry.size)
            .map_err(|_| RuntimeError::GuestProgramTooLarge {
                bytes: entry.size, maximum: MAX_GUEST_PROGRAM_BYTES,
            })?;
        let _code_reservation = budget.try_reserve(program_bytes)
            .map_err(RuntimeError::MemoryBudget)?;

        let mut code = Vec::new();
        code.try_reserve_exact(program_bytes)
            .map_err(|_| RuntimeError::AllocationFailed { bytes: program_bytes })?;
        code.resize(program_bytes, 0);
        self.packages[package_index]
            .read_range(resource_id, 0, &mut code)
            .map_err(RuntimeError::ResourceStream)?;

        // Runtime retains mapped guest regions between executions. The initial
        // data and stack mappings are deliberately bounded and separately
        // budget-reserved; future image/heap mappings can share this same space.
        let mut address_space = self.guest_memory.take().unwrap_or_else(GuestAddressSpace::new);
        if !address_space.contains(DEFAULT_GUEST_DATA_BASE, DEFAULT_GUEST_DATA_SIZE)
            && !address_space.overlaps(DEFAULT_GUEST_DATA_BASE, DEFAULT_GUEST_DATA_SIZE)
        {
            if let Err(error) = address_space.map_region(
                &budget, DEFAULT_GUEST_DATA_BASE, DEFAULT_GUEST_DATA_SIZE,
            ) {
                self.guest_memory = Some(address_space);
                return Err(RuntimeError::GuestMemory(error));
            }
        }
        if !address_space.contains(DEFAULT_GUEST_STACK_BASE, DEFAULT_GUEST_STACK_SIZE) {
            if let Err(error) = address_space.map_region(
                &budget, DEFAULT_GUEST_STACK_BASE, DEFAULT_GUEST_STACK_SIZE,
            ) {
                self.guest_memory = Some(address_space);
                return Err(RuntimeError::GuestMemory(error));
            }
        }
        if !address_space.contains(DEFAULT_GUEST_CODE_BASE, DEFAULT_GUEST_CODE_SIZE) {
            if address_space.overlaps(DEFAULT_GUEST_CODE_BASE, DEFAULT_GUEST_CODE_SIZE) {
                self.guest_memory = Some(address_space);
                return Err(RuntimeError::GuestMemory(GuestMemoryError::RegionOverlap {
                    address: DEFAULT_GUEST_CODE_BASE,
                    size: DEFAULT_GUEST_CODE_SIZE,
                }));
            }
            if let Err(error) = address_space.map_region(
                &budget, DEFAULT_GUEST_CODE_BASE, DEFAULT_GUEST_CODE_SIZE,
            ) {
                self.guest_memory = Some(address_space);
                return Err(RuntimeError::GuestMemory(error));
            }
        }
        // Runtime may reuse this arena after a previous run left it RX.
        // Restore write permission only while updating the bounded code bytes,
        // then seal the arena read+execute (never writable+executable).
        if let Err(error) = address_space.protect_range(
            DEFAULT_GUEST_CODE_BASE,
            DEFAULT_GUEST_CODE_SIZE,
            GuestPageProtection::READ_WRITE,
        ) {
            self.guest_memory = Some(address_space);
            return Err(RuntimeError::GuestMemory(error));
        }
        if let Err(error) = address_space.write(DEFAULT_GUEST_CODE_BASE, &code) {
            self.guest_memory = Some(address_space);
            return Err(RuntimeError::GuestMemory(error));
        }
        if let Err(error) = address_space.protect_range(
            DEFAULT_GUEST_CODE_BASE,
            DEFAULT_GUEST_CODE_SIZE,
            GuestPageProtection::READ_EXECUTE,
        ) {
            self.guest_memory = Some(address_space);
            return Err(RuntimeError::GuestMemory(error));
        }
        let stack_top = DEFAULT_GUEST_STACK_BASE + DEFAULT_GUEST_STACK_SIZE as u64;
        let stack_probe = stack_top - 8;
        if !address_space.contains(stack_probe, 8) {
            self.guest_memory = Some(address_space);
            return Err(RuntimeError::Cpu(CpuError::MemoryOutOfBounds {
                ip: 0, address: stack_probe, size: 8,
            }));
        }
        let mut state = match CpuState::try_with_address_space(address_space, stack_top) {
            Ok(state) => state,
            Err(error) => return Err(RuntimeError::Cpu(error)),
        };
        let execution = execute_x86_64_mapped_in_place(
            DEFAULT_GUEST_CODE_BASE, program_bytes, &mut state, max_steps,
        );
        let report = GuestExecutionReport {
            resource_id,
            program_bytes,
            final_instruction_pointer: state.instruction_pointer(),
            rax: state.rax(),
        };
        self.guest_memory = Some(state.into_address_space());
        execution.map_err(RuntimeError::Cpu)?;
        drop(code);
        Ok(report)
    }

    /// Creates bounded runtime-owned foundations. Failure leaves no partial
    /// owned subsystems and moves the runtime into Failed state.
    pub fn bootstrap(&mut self) -> Result<(), RuntimeError> {
        if self.status.state != RuntimeState::Created {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Initializing,
            });
        }
        self.status.transition(RuntimeState::Initializing)?;
        if let Err(error) = self.config.validate() {
            self.status.transition(RuntimeState::Failed)?;
            return Err(error);
        }

        let budget = MemoryBudget::new(self.config.memory_budget_bytes);
        let cache = ChunkCache::with_budget(self.config.resource_cache_bytes, budget.clone());

        self.memory_budget = Some(budget);
        self.resource_cache = Some(cache);
        self.status.memory_ready = true;
        self.status.resources_ready = true;
        // CPU interpreter is a library subsystem; no host threads or guest
        // memory are allocated at bootstrap time.
        self.status.cpu_ready = true;
        self.status.transition(RuntimeState::Ready)?;
        Ok(())
    }

    /// The platform bridge calls this after successfully creating a graphics device.
    pub fn mark_graphics_ready(&mut self) -> Result<(), RuntimeError> {
        if self.status.state != RuntimeState::Ready {
            return Err(RuntimeError::InvalidTransition {
                from: self.status.state,
                to: RuntimeState::Ready,
            });
        }
        self.status.graphics_ready = true;
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), RuntimeError> {
        if !self.status.graphics_ready {
            return Err(RuntimeError::GraphicsNotReady);
        }
        self.status.transition(RuntimeState::Running)
    }

    pub fn stop(&mut self) -> Result<(), RuntimeError> {
        self.status.transition(RuntimeState::Stopped)?;
        self.guest_memory = None;
        self.hle_registry = hle::HleRegistry::new();
        self.hle_shims = hle::HleShimTable::new();
        self.hle_functions = hle::HleFunctionTable::new();
        self.hle_virtual_memory = hle::HleVirtualMemory::new();
        self.chunk_tables.clear();
        self.chunk_tables_v2.clear();
        self.packages.clear();
        self.packages_v2.clear();
        self.rpf9_archives.clear();
        self.resource_cache = None;
        self.memory_budget = None;
        self.status.memory_ready = false;
        self.status.resources_ready = false;
        self.status.cpu_ready = false;
        self.status.graphics_ready = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_creates_shared_budget_and_resource_cache() {
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 16 * 1024 * 1024,
            resource_cache_bytes: 4 * 1024 * 1024,
        });
        runtime.bootstrap().unwrap();
        let status = runtime.status();
        assert_eq!(status.state, RuntimeState::Ready);
        assert!(status.memory_ready && status.resources_ready && status.cpu_ready);
        assert!(!status.graphics_ready);
        assert_eq!(runtime.memory_budget().unwrap().limit_bytes(), 16 * 1024 * 1024);
        assert_eq!(runtime.resource_cache().unwrap().capacity_bytes(), 4 * 1024 * 1024);
    }

    #[test]
    fn graphics_gate_prevents_start_until_platform_ready() {
        let mut runtime = Runtime::new(RuntimeConfig::default());
        runtime.bootstrap().unwrap();
        assert_eq!(runtime.start(), Err(RuntimeError::GraphicsNotReady));
        runtime.mark_graphics_ready().unwrap();
        runtime.start().unwrap();
        assert_eq!(runtime.status().state, RuntimeState::Running);
    }

    #[test]
    fn invalid_config_fails_without_partial_subsystems() {
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 8,
            resource_cache_bytes: 9,
        });
        assert!(runtime.bootstrap().is_err());
        assert_eq!(runtime.status().state, RuntimeState::Failed);
        assert!(runtime.memory_budget().is_none());
        assert!(runtime.resource_cache().is_none());
    }

    #[test]
    fn illegal_transitions_are_rejected() {
        let mut status = RuntimeStatus::new();
        assert!(status.transition(RuntimeState::Running).is_err());
        assert_eq!(status.state, RuntimeState::Created);
    }


    fn temporary_rpf9_file_with_payload(payload: &[u8]) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ixr-runtime-rpf9-{}-{}.rpf9",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));
        let mut bytes = vec![0u8; ixr_loader::rpf9::RPF9_HEADER_SIZE + payload.len()];
        bytes[..4].copy_from_slice(&ixr_loader::rpf9::RPF9_MAGIC);
        bytes[4..8].copy_from_slice(&608u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&576u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&144u32.to_le_bytes());
        bytes[0x18..0x1c].copy_from_slice(&0x47A00u32.to_le_bytes());
        bytes[ixr_loader::rpf9::RPF9_HEADER_SIZE..].copy_from_slice(payload);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn runtime_opens_rpf9_read_only_and_streams_bounded_opaque_ranges() {
        let path = temporary_rpf9_file_with_payload(b"opaque-fixture-bytes");
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 1024 * 1024,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();

        let index = runtime.open_rpf9_archive(&path).unwrap();
        assert_eq!(index, 0);
        assert_eq!(runtime.rpf9_archive_count(), 1);
        assert_eq!(budget.used_bytes(), ixr_loader::rpf9::RPF9_HEADER_SIZE);
        assert_eq!(
            runtime.rpf9_archive_header(index).unwrap().magic(),
            ixr_loader::rpf9::RPF9_MAGIC,
        );
        let regions = runtime.rpf9_archive_regions(index).unwrap();
        assert_eq!(regions.header.length, 64);
        assert_eq!(regions.opaque_remainder.unwrap().offset, 64);

        let mut output = [0u8; 6];
        assert_eq!(runtime.read_rpf9_opaque_range(index, 64, &mut output).unwrap(), 6);
        assert_eq!(&output, b"opaque");
        assert!(matches!(
            runtime.read_rpf9_opaque_range(index, 0, &mut [0u8; 4]),
            Err(RuntimeError::Rpf9Archive(
                ixr_loader::rpf9::Rpf9ArchiveError::NotOpaqueRange { offset: 0 }
            ))
        ));
        assert!(matches!(
            runtime.read_rpf9_opaque_range(index, 80, &mut [0u8; 8]),
            Err(RuntimeError::Rpf9Archive(
                ixr_loader::rpf9::Rpf9ArchiveError::RangeOutOfBounds { .. }
            ))
        ));

        runtime.stop().unwrap();
        assert_eq!(runtime.rpf9_archive_count(), 0);
        assert_eq!(budget.used_bytes(), 0);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn runtime_rejects_invalid_rpf9_archive_before_retaining_it() {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ixr-runtime-invalid-rpf9-{}-{}.rpf9",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::write(&path, [0u8; 64]).unwrap();

        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 1024 * 1024,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();
        assert!(matches!(
            runtime.open_rpf9_archive(&path),
            Err(RuntimeError::Rpf9Archive(
                ixr_loader::rpf9::Rpf9ArchiveError::Header(
                    ixr_loader::rpf9::Rpf9HeaderError::InvalidMagic { .. }
                )
            ))
        ));
        assert_eq!(runtime.rpf9_archive_count(), 0);
        assert_eq!(budget.used_bytes(), 0);
        runtime.stop().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    fn temporary_package_file_with_payload(payload: &[u8]) -> std::path::PathBuf {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ixr-runtime-package-{}-{}.ixrp",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));
        let payload_offset = 16 + 24;
        let mut bytes = vec![0u8; payload_offset + payload.len()];
        bytes[0..4].copy_from_slice(b"IXRP");
        bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&16u32.to_le_bytes());
        bytes[16..24].copy_from_slice(&7u64.to_le_bytes());
        bytes[24..32].copy_from_slice(&(payload_offset as u64).to_le_bytes());
        bytes[32..40].copy_from_slice(&(payload.len() as u64).to_le_bytes());
        bytes[payload_offset..].copy_from_slice(payload);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(&bytes).unwrap();
        path
    }

    fn temporary_package_file() -> std::path::PathBuf {
        temporary_package_file_with_payload(b"data")
    }

    fn pe32_plus_fixture() -> Vec<u8> {
        const PE_OFFSET: usize = 0x80;
        const OPTIONAL_OFFSET: usize = PE_OFFSET + 4 + 20;
        const SECTION_OFFSET: usize = OPTIONAL_OFFSET + 0xf0;
        let mut bytes = vec![0u8; 0x400];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&(PE_OFFSET as u32).to_le_bytes());
        bytes[PE_OFFSET..PE_OFFSET + 4].copy_from_slice(b"PE\0\0");

        let coff = PE_OFFSET + 4;
        bytes[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes());
        bytes[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
        bytes[coff + 16..coff + 18].copy_from_slice(&0xf0u16.to_le_bytes());

        bytes[OPTIONAL_OFFSET..OPTIONAL_OFFSET + 2].copy_from_slice(&0x020bu16.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 16..OPTIONAL_OFFSET + 20].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 24..OPTIONAL_OFFSET + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 32..OPTIONAL_OFFSET + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 36..OPTIONAL_OFFSET + 40].copy_from_slice(&0x200u32.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 56..OPTIONAL_OFFSET + 60].copy_from_slice(&0x2000u32.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 60..OPTIONAL_OFFSET + 64].copy_from_slice(&0x200u32.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 108..OPTIONAL_OFFSET + 112].copy_from_slice(&16u32.to_le_bytes());

        bytes[SECTION_OFFSET..SECTION_OFFSET + 8].copy_from_slice(b".text\0\0\0");
        bytes[SECTION_OFFSET + 8..SECTION_OFFSET + 12].copy_from_slice(&0x300u32.to_le_bytes());
        bytes[SECTION_OFFSET + 12..SECTION_OFFSET + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[SECTION_OFFSET + 16..SECTION_OFFSET + 20].copy_from_slice(&0x200u32.to_le_bytes());
        bytes[SECTION_OFFSET + 20..SECTION_OFFSET + 24].copy_from_slice(&0x200u32.to_le_bytes());
        bytes[SECTION_OFFSET + 36..SECTION_OFFSET + 40].copy_from_slice(&0x6000_0000u32.to_le_bytes());
        bytes[0x200..0x400].fill(0xA5);
        bytes
    }

    fn pe32_plus_writable_import_fixture() -> Vec<u8> {
        const PE_OFFSET: usize = 0x80;
        const COFF_OFFSET: usize = PE_OFFSET + 4;
        const OPTIONAL_OFFSET: usize = COFF_OFFSET + 20;
        const SECTION_OFFSET: usize = OPTIONAL_OFFSET + 0xf0;
        let mut bytes = vec![0u8; 0x800];
        let base = pe32_plus_fixture();
        bytes[..base.len()].copy_from_slice(&base);

        bytes[COFF_OFFSET + 2..COFF_OFFSET + 4].copy_from_slice(&2u16.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 56..OPTIONAL_OFFSET + 60].copy_from_slice(&0x3000u32.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 112 + 8..OPTIONAL_OFFSET + 112 + 12].copy_from_slice(&0x2040u32.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 112 + 12..OPTIONAL_OFFSET + 112 + 16].copy_from_slice(&0x28u32.to_le_bytes());

        let idata = SECTION_OFFSET + 40;
        bytes[idata..idata + 8].copy_from_slice(b".idata\0\0");
        bytes[idata + 8..idata + 12].copy_from_slice(&0x400u32.to_le_bytes());
        bytes[idata + 12..idata + 16].copy_from_slice(&0x2000u32.to_le_bytes());
        bytes[idata + 16..idata + 20].copy_from_slice(&0x400u32.to_le_bytes());
        bytes[idata + 20..idata + 24].copy_from_slice(&0x400u32.to_le_bytes());
        bytes[idata + 36..idata + 40].copy_from_slice(&0xC000_0040u32.to_le_bytes());

        // Import descriptor and its all-zero terminator.
        bytes[0x440..0x468].fill(0);
        bytes[0x440..0x444].copy_from_slice(&0x2080u32.to_le_bytes());
        bytes[0x44c..0x450].copy_from_slice(&0x20C0u32.to_le_bytes());
        bytes[0x450..0x454].copy_from_slice(&0x20A0u32.to_le_bytes());

        // Name import, ordinal import, then thunk terminator.
        bytes[0x480..0x488].copy_from_slice(&0x2100u64.to_le_bytes());
        bytes[0x488..0x490].copy_from_slice(&((1u64 << 63) | 7).to_le_bytes());
        bytes[0x490..0x498].copy_from_slice(&0u64.to_le_bytes());
        bytes[0x4C0..0x4CD].copy_from_slice(b"KERNEL32.dll\0");
        bytes[0x500..0x502].copy_from_slice(&0x42u16.to_le_bytes());
        bytes[0x502..0x508].copy_from_slice(b"Sleep\0");
        bytes
    }

    fn runtime_with_import_fixture(register_ordinal_shim: bool) -> (Runtime, Vec<u8>) {
        let bytes = pe32_plus_writable_import_fixture();
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 0x20_000,
            resource_cache_bytes: 0x1000,
        });
        runtime.bootstrap().unwrap();
        runtime.load_pe32_plus(&bytes).unwrap();

        let shim_base = 0x5000_0000;
        {
            let budget = runtime.memory_budget().unwrap().clone();
            let memory = runtime.guest_memory_mut().unwrap();
            let shim = memory.map_region(&budget, shim_base, 0x1000).unwrap();
            shim.write(shim_base + 0x10, &[0xC3]).unwrap();
            shim.write(shim_base + 0x20, &[0xC3]).unwrap();
            memory.protect_range(shim_base, 0x1000, GuestPageProtection::READ_EXECUTE).unwrap();
        }

        runtime.hle_registry_mut()
            .register_name(b"KERNEL32.dll", b"Sleep", hle::HleApiId(11)).unwrap();
        runtime.hle_registry_mut()
            .register_ordinal(b"KERNEL32.dll", 7, hle::HleApiId(12)).unwrap();
        runtime.register_hle_shim(hle::HleApiId(11), shim_base + 0x10).unwrap();
        if register_ordinal_shim {
            runtime.register_hle_shim(hle::HleApiId(12), shim_base + 0x20).unwrap();
        }
        (runtime, bytes)
    }

    #[test]
    fn runtime_raw_resource_reads_use_package_scoped_shared_cache() {
        use ixr_resource::ResourceId;

        let path_a = temporary_package_file_with_payload(b"data");
        let path_b = temporary_package_file_with_payload(b"game");
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 1024 * 1024,
            resource_cache_bytes: 128,
        });
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();
        let package_a = runtime.open_package(&path_a).unwrap();
        let package_b = runtime.open_package(&path_b).unwrap();
        assert_eq!((package_a, package_b), (0, 1));
        let budget_before_cache = budget.used_bytes();

        let mut output_a = [0u8; 4];
        let first_a = runtime.read_resource_range(package_a, ResourceId(7), 0, &mut output_a).unwrap();
        assert_eq!(&output_a, b"data");
        assert!(!first_a.cache_hit);
        assert!(first_a.cache_inserted);

        let mut output_b = [0u8; 4];
        let first_b = runtime.read_resource_range(package_b, ResourceId(7), 0, &mut output_b).unwrap();
        assert_eq!(&output_b, b"game");
        assert!(!first_b.cache_hit);
        assert!(first_b.cache_inserted);
        assert_eq!(runtime.resource_cache().unwrap().entry_count(), 2);
        assert_eq!(budget.used_bytes(), budget_before_cache + 8);

        output_a.fill(0);
        let second_a = runtime.read_resource_range(package_a, ResourceId(7), 0, &mut output_a).unwrap();
        assert_eq!(&output_a, b"data");
        assert!(second_a.cache_hit);
        assert!(!second_a.cache_inserted);

        runtime.stop().unwrap();
        assert_eq!(budget.used_bytes(), 0);
        drop(runtime);
        std::fs::remove_file(path_a).unwrap();
        std::fs::remove_file(path_b).unwrap();
    }

    fn temporary_package_v2_file_with_resources(
        resources: &[(ixr_resource::ResourceId, Vec<u8>)],
        chunk_size: usize,
    ) -> std::path::PathBuf {
        use ixr_resource::package_v2::PackageWriterV2;
        use ixr_resource::packer::PackOptions;
        use std::io::Cursor;
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ixr-runtime-package-v2-{}-{}.ixrp",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let budget = MemoryBudget::new(8 * 1024 * 1024);
        let mut writer = PackageWriterV2::new(file).unwrap();
        for (resource_id, payload) in resources {
            writer.add_resource(
                *resource_id,
                &mut Cursor::new(payload.as_slice()),
                payload.len() as u64,
                PackOptions { chunk_size, ..PackOptions::default() },
                &budget,
            ).unwrap();
        }
        writer.finish().unwrap();
        path
    }

    fn temporary_package_v2_file_with_payload(payload: &[u8]) -> std::path::PathBuf {
        temporary_package_v2_file_with_resources(
            &[(ixr_resource::ResourceId(91), payload.to_vec())],
            1024,
        )
    }

    #[test]
    fn runtime_opens_v2_packages_and_reads_decoded_ranges_under_shared_budget() {
        let payload = vec![b'V'; 8192];
        let path = temporary_package_v2_file_with_payload(&payload);
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 2 * 1024 * 1024,
            resource_cache_bytes: 128 * 1024,
        });
        runtime.bootstrap().unwrap();

        let budget = runtime.memory_budget().unwrap().clone();
        let package_index = runtime.open_package_v2(&path).unwrap();
        assert_eq!(package_index, 0);
        assert_eq!(runtime.package_v2_count(), 1);
        let package_index_bytes = budget.used_bytes();
        assert!(package_index_bytes > 0);

        let mut output = [0u8; 1536];
        let stats = runtime.read_decoded_resource_range_v2(
            package_index,
            ixr_resource::ResourceId(91),
            768,
            &mut output,
        ).unwrap();
        assert_eq!(output, payload[768..2304]);
        assert_eq!(stats.bytes_written, output.len());
        assert_eq!(stats.chunks_decoded, 3);
        assert_eq!(stats.cache_hits, 0);
        assert_eq!(stats.cache_insertions, 3);
        assert_eq!(runtime.cached_v2_chunk_table_count(), 1);
        let retained_table_bytes = runtime.cached_v2_chunk_table_reserved_bytes();
        let retained_cache_bytes = runtime.resource_cache().unwrap().used_bytes();
        assert!(retained_table_bytes > 0);
        assert_eq!(retained_cache_bytes, 3 * 1024);
        assert_eq!(budget.used_bytes(), package_index_bytes + retained_table_bytes + retained_cache_bytes);

        // Repeating the same range should use both cached chunks without
        // growing metadata or decoded-payload reservations.
        let before_repeat = budget.used_bytes();
        let mut repeated = [0u8; 1536];
        let repeated_stats = runtime.read_decoded_resource_range_v2(
            package_index,
            ixr_resource::ResourceId(91),
            768,
            &mut repeated,
        ).unwrap();
        assert_eq!(repeated, payload[768..2304]);
        assert_eq!(repeated_stats.chunks_decoded, 0);
        assert_eq!(repeated_stats.cache_hits, 3);
        assert_eq!(repeated_stats.cache_insertions, 0);
        assert_eq!(budget.used_bytes(), before_repeat);

        runtime.stop().unwrap();
        assert_eq!(runtime.package_v2_count(), 0);
        assert_eq!(budget.used_bytes(), 0);
        drop(runtime);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn runtime_streams_multiple_v2_resources_and_evicts_decoded_chunks_under_cache_pressure() {
        let resource_bytes = 32 * 1024;
        let resources = vec![
            (ixr_resource::ResourceId(101), vec![0x11; resource_bytes]),
            (ixr_resource::ResourceId(202), vec![0x22; resource_bytes]),
            (ixr_resource::ResourceId(303), vec![0x33; resource_bytes]),
        ];
        let path = temporary_package_v2_file_with_resources(&resources, 4096);
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 2 * 1024 * 1024,
            resource_cache_bytes: 64 * 1024,
        });
        runtime.bootstrap().unwrap();

        let budget = runtime.memory_budget().unwrap().clone();
        let package_index = runtime.open_package_v2(&path).unwrap();
        let index_bytes = budget.used_bytes();

        for (resource_id, expected) in &resources {
            let mut output = vec![0u8; expected.len()];
            let stats = runtime.read_decoded_resource_range_v2(
                package_index,
                *resource_id,
                0,
                &mut output,
            ).unwrap();
            assert_eq!(output, *expected);
            assert_eq!(stats.bytes_written, expected.len());
            assert_eq!(stats.chunks_decoded, expected.len() / 4096);
            assert_eq!(stats.cache_hits, 0);
            assert_eq!(stats.cache_insertions, expected.len() / 4096);
            assert!(runtime.resource_cache().unwrap().used_bytes() <= 64 * 1024);
        }

        // Three resources exceed the 64 KiB decoded cache, so the oldest
        // decoded chunks must be evicted while all three compact tables remain
        // within the bounded metadata LRU.
        assert_eq!(runtime.cached_v2_chunk_table_count(), 3);
        assert!(runtime.cached_v2_chunk_table_reserved_bytes() > 0);
        assert_eq!(runtime.resource_cache().unwrap().used_bytes(), 64 * 1024);

        let before_hit = budget.used_bytes();
        let mut cached_output = vec![0u8; resource_bytes];
        let cached = runtime.read_decoded_resource_range_v2(
            package_index,
            ixr_resource::ResourceId(303),
            0,
            &mut cached_output,
        ).unwrap();
        assert_eq!(cached_output, resources[2].1);
        assert_eq!(cached.chunks_decoded, 0);
        assert_eq!(cached.cache_hits, resource_bytes / 4096);
        assert_eq!(cached.cache_insertions, 0);
        assert_eq!(budget.used_bytes(), before_hit);

        // The first resource was displaced by the cache's LRU pressure and
        // must be read and decoded again, without corrupting other resources.
        let mut evicted_output = vec![0u8; resource_bytes];
        let evicted = runtime.read_decoded_resource_range_v2(
            package_index,
            ixr_resource::ResourceId(101),
            0,
            &mut evicted_output,
        ).unwrap();
        assert_eq!(evicted_output, resources[0].1);
        assert_eq!(evicted.chunks_decoded, resource_bytes / 4096);
        assert_eq!(evicted.cache_hits, 0);
        assert_eq!(runtime.cached_v2_chunk_table_count(), 3);
        assert!(budget.used_bytes() <= budget.limit_bytes());
        assert!(budget.used_bytes() > index_bytes);

        runtime.stop().unwrap();
        assert_eq!(runtime.cached_v2_chunk_table_count(), 0);
        assert_eq!(budget.used_bytes(), 0);
        drop(runtime);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn runtime_owns_file_backed_packages_and_charges_the_shared_budget() {
        let path = temporary_package_file();
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 1024,
            resource_cache_bytes: 128,
        });
        runtime.bootstrap().unwrap();

        let budget = runtime.memory_budget().unwrap().clone();
        let package_index = runtime.open_package(&path).unwrap();
        assert_eq!(package_index, 0);
        assert_eq!(runtime.package_count(), 1);
        assert!(budget.used_bytes() > 0);

        let mut workspace = ixr_resource::decompression::DecompressionWorkspace::try_new(
            &budget,
            4,
            4,
        ).unwrap();
        let decoded = runtime
            .package_reader_mut(package_index)
            .unwrap()
            .read_and_decode(
                ixr_resource::ResourceId(7),
                0,
                4,
                &mut workspace,
                |input, output| {
                    output[..input.len()].copy_from_slice(input);
                    Ok::<usize, ()>(input.len())
                },
            )
            .unwrap();
        assert_eq!(decoded, b"data");
        let retained_index_estimate =
            std::mem::size_of::<(ixr_resource::ResourceId, ixr_resource::ResourceEntry)>() + 16;
        assert!(budget.used_bytes() >= retained_index_estimate + 8);
        drop(workspace);

        runtime.stop().unwrap();
        assert_eq!(runtime.package_count(), 0);
        assert_eq!(budget.used_bytes(), 0);
        drop(runtime);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn runtime_owns_persistent_guest_memory_and_releases_it_on_stop() {
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 1024 * 1024,
            resource_cache_bytes: 128,
        });
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();
        runtime.allocate_guest_memory(0x1000, 4096).unwrap();
        assert_eq!(budget.used_bytes(), 4097);
        assert_eq!(runtime.guest_memory().unwrap().base_address(), 0x1000);
        runtime.guest_memory_mut().unwrap().write(0x1010, b"IXR guest").unwrap();
        let mut output = [0; 9];
        runtime.guest_memory().unwrap().read(0x1010, &mut output).unwrap();
        assert_eq!(&output, b"IXR guest");
        assert!(matches!(runtime.allocate_guest_memory(0x2000, 1024), Err(RuntimeError::GuestMemoryAlreadyAllocated)));
        runtime.stop().unwrap();
        assert_eq!(budget.used_bytes(), 0);
        assert!(runtime.guest_memory().is_none());
    }

    #[test]
    fn runtime_loads_validated_pe32_plus_into_budgeted_guest_memory() {
        let bytes = pe32_plus_fixture();
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 0x4000,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();

        let report = runtime.load_pe32_plus(&bytes).unwrap();
        assert_eq!(report.image_base, 0x1_4000_0000);
        assert_eq!(report.mapped_base, 0x1_4000_0000);
        assert_eq!(report.relocations_applied, 0);
        assert_eq!(report.import_directory, None);
        assert_eq!(report.import_module_count, 0);
        assert_eq!(report.image_size, 0x2000);
        assert_eq!(report.entry_point_rva, 0x1000);
        assert_eq!(report.section_count, 1);
        assert_eq!(budget.used_bytes(), 0x2002);

        let memory = runtime.guest_memory().unwrap();
        assert!(memory.check_access(
            0x1_4000_0000, 0x200, ixr_memory::GuestMemoryAccess::Read
        ).is_ok());
        assert!(memory.check_access(
            0x1_4000_1000, 0x300, ixr_memory::GuestMemoryAccess::Execute
        ).is_ok());
        assert!(matches!(
            memory.check_access(
                0x1_4000_1000, 1, ixr_memory::GuestMemoryAccess::Write
            ),
            Err(GuestMemoryError::ProtectionViolation { .. })
        ));
        assert_eq!(&memory.as_slice()[..0x200], &bytes[..0x200]);
        assert_eq!(&memory.as_slice()[0x1000..0x1200], &bytes[0x200..0x400]);
        assert!(memory.as_slice()[0x1200..0x1300].iter().all(|byte| *byte == 0));

        runtime.stop().unwrap();
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn runtime_hle_registry_resolves_pe_imports_into_guest_iat() {
        let (mut runtime, image_bytes) = runtime_with_import_fixture(true);
        let report = runtime.resolve_pe32_plus_imports(&image_bytes, 0x1_4000_0000).unwrap();
        assert_eq!(report, PeImportResolutionReport {
            modules_resolved: 1,
            symbols_resolved: 2,
        });

        let memory = runtime.guest_memory().unwrap();
        let mut named = [0u8; 8];
        let mut ordinal = [0u8; 8];
        memory.read(0x1_4000_0000 + 0x20A0, &mut named).unwrap();
        memory.read(0x1_4000_0000 + 0x20A8, &mut ordinal).unwrap();
        assert_eq!(u64::from_le_bytes(named), 0x5000_0010);
        assert_eq!(u64::from_le_bytes(ordinal), 0x5000_0020);
        assert!(memory.check_access(0x5000_0010, 1, GuestMemoryAccess::Execute).is_ok());
        assert!(memory.check_access(0x5000_0020, 1, GuestMemoryAccess::Execute).is_ok());
    }

    #[test]
    fn missing_hle_shim_does_not_partially_patch_pe_iat() {
        let (mut runtime, image_bytes) = runtime_with_import_fixture(false);
        assert!(matches!(
            runtime.resolve_pe32_plus_imports(&image_bytes, 0x1_4000_0000),
            Err(RuntimePeImportError::Resolution(PeImportResolutionError::UnresolvedImport {
                symbol: ixr_loader::pe::PeImportSymbol::Ordinal { ordinal: 7 },
                ..
            }))
        ));

        let memory = runtime.guest_memory().unwrap();
        let mut named = [0xFFu8; 8];
        let mut ordinal = [0xFFu8; 8];
        memory.read(0x1_4000_0000 + 0x20A0, &mut named).unwrap();
        memory.read(0x1_4000_0000 + 0x20A8, &mut ordinal).unwrap();
        assert_eq!(named, [0; 8]);
        assert_eq!(ordinal, [0; 8]);
    }

    #[test]
    fn runtime_executes_pe_iat_call_through_registered_hle_function() {
        fn return_rcx(context: &mut hle::HleExecutionContext<'_>) -> Result<u64, CpuError> {
            Ok(context.argument(0).unwrap_or(0))
        }

        // Self-authored PE code:
        // mov ecx, 0x55 ; call qword ptr [rip + 0x1095] ; ret
        // The IAT slot at RVA 0x20A0 is populated with the HLE shim address.
        let mut bytes = pe32_plus_writable_import_fixture();
        bytes[0x200..0x20C].copy_from_slice(&[
            0xB9, 0x55, 0x00, 0x00, 0x00,
            0xFF, 0x15, 0x95, 0x10, 0x00, 0x00,
            0xC3,
        ]);

        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 4 * 1024 * 1024,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();

        const SHIM_BASE: u64 = 0x5000_0000;
        runtime.allocate_guest_memory(SHIM_BASE, 0x1000).unwrap();
        {
            let memory = runtime.guest_memory_mut().unwrap();
            memory.write(SHIM_BASE + 0x10, &[0xC3]).unwrap();
            memory.write(SHIM_BASE + 0x20, &[0xC3]).unwrap();
            memory.protect_range(
                SHIM_BASE,
                0x1000,
                GuestPageProtection::READ_EXECUTE,
            ).unwrap();
        }

        runtime.hle_registry_mut()
            .register_name(b"KERNEL32.dll", b"Sleep", hle::HleApiId(11)).unwrap();
        runtime.hle_registry_mut()
            .register_ordinal(b"KERNEL32.dll", 7, hle::HleApiId(12)).unwrap();
        runtime.register_hle_shim(hle::HleApiId(11), SHIM_BASE + 0x10).unwrap();
        runtime.register_hle_shim(hle::HleApiId(12), SHIM_BASE + 0x20).unwrap();
        runtime.register_hle_function(hle::HleApiId(11), return_rcx).unwrap();
        runtime.register_hle_function(hle::HleApiId(12), return_rcx).unwrap();

        runtime.mark_graphics_ready().unwrap();
        runtime.start().unwrap();

        let report = runtime.load_and_execute_pe32_plus(&bytes, 32).unwrap();
        assert_eq!(report.entry_point, 0x1_4000_1000);
        assert_eq!(report.rax, 0x55);
        assert_eq!(report.final_instruction_pointer, 0x1_4000_100C);

        let memory = runtime.guest_memory().unwrap();
        let mut named_iat = [0u8; 8];
        let mut ordinal_iat = [0u8; 8];
        memory.read(0x1_4000_20A0, &mut named_iat).unwrap();
        memory.read(0x1_4000_20A8, &mut ordinal_iat).unwrap();
        assert_eq!(u64::from_le_bytes(named_iat), SHIM_BASE + 0x10);
        assert_eq!(u64::from_le_bytes(ordinal_iat), SHIM_BASE + 0x20);
        assert_eq!(memory.region_count(), 4, "shim, image, data and stack must coexist");

        runtime.stop().unwrap();
    }

    #[test]
    fn runtime_installs_kernel32_baseline_and_executes_get_current_process_id() {
        // Self-authored PE entry point: call [IAT:GetCurrentProcessId] ; ret.
        let mut bytes = pe32_plus_writable_import_fixture();
        bytes[0x200..0x207].copy_from_slice(&[
            0xFF, 0x15, 0x9A, 0x10, 0x00, 0x00, 0xC3,
        ]);
        bytes[0x488..0x490].fill(0); // Keep only the named import.
        bytes[0x502..0x516].copy_from_slice(b"GetCurrentProcessId\0");

        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 4 * 1024 * 1024,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        assert_eq!(runtime.install_kernel32_baseline_hle().unwrap(), 20);
        assert_eq!(runtime.hle_registry().len(), 20);
        assert_eq!(runtime.hle_shims().len(), 20);
        assert_eq!(runtime.hle_functions().len(), 20);

        runtime.mark_graphics_ready().unwrap();
        runtime.start().unwrap();
        let report = runtime.load_and_execute_pe32_plus(&bytes, 16).unwrap();
        assert_eq!(report.rax, 1);
        assert_eq!(report.final_instruction_pointer, 0x1_4000_1007);

        let memory = runtime.guest_memory().unwrap();
        let mut iat_entry = [0u8; 8];
        memory.read(0x1_4000_20A0, &mut iat_entry).unwrap();
        assert_eq!(u64::from_le_bytes(iat_entry), 0x6000_0010);
        assert!(memory.check_access(
            0x6000_0010, 1, GuestMemoryAccess::Execute,
        ).is_ok());
        assert!(matches!(
            memory.check_access(0x6000_0010, 1, GuestMemoryAccess::Write),
            Err(GuestMemoryError::ProtectionViolation { .. }),
        ));
        assert_eq!(memory.region_count(), 4);

        runtime.stop().unwrap();
        assert!(runtime.hle_registry().is_empty());
        assert!(runtime.hle_shims().is_empty());
        assert!(runtime.hle_functions().is_empty());
    }

    #[test]
    fn runtime_executes_get_command_line_w_through_pe_import_and_returns_guest_storage() {
        // Self-authored PE entry point: call [IAT:GetCommandLineW] ; ret.
        let mut bytes = pe32_plus_writable_import_fixture();
        bytes[0x200..0x207].copy_from_slice(&[
            0xFF, 0x15, 0x9A, 0x10, 0x00, 0x00, 0xC3,
        ]);
        bytes[0x488..0x490].fill(0);
        bytes[0x502..0x512].copy_from_slice(b"GetCommandLineW\0");

        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 4 * 1024 * 1024,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        assert_eq!(runtime.install_kernel32_baseline_hle().unwrap(), 20);
        runtime.mark_graphics_ready().unwrap();
        runtime.start().unwrap();

        let report = runtime.load_and_execute_pe32_plus(&bytes, 16).unwrap();
        assert_eq!(report.rax, 0x2_0000_0000);
        assert_eq!(report.final_instruction_pointer, 0x1_4000_1007);
        assert_eq!(runtime.hle_virtual_memory.allocation_count(), 1);
        assert_eq!(runtime.hle_virtual_memory.allocated_bytes(), 0x1000);

        let memory = runtime.guest_memory().unwrap();
        let mut raw = [0u8; 64];
        memory.read(report.rax, &mut raw).unwrap();
        let units = raw.chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|unit| *unit != 0)
            .collect::<Vec<_>>();
        assert_eq!(String::from_utf16(&units).unwrap(), "C:\\IXR\\Game.exe");

        let mut iat_entry = [0u8; 8];
        memory.read(0x1_4000_20A0, &mut iat_entry).unwrap();
        assert_eq!(u64::from_le_bytes(iat_entry), 0x6000_00E0);

        runtime.stop().unwrap();
        assert_eq!(runtime.hle_virtual_memory.allocation_count(), 0);
        assert!(runtime.guest_memory().is_none());
    }

    #[test]
    fn runtime_resolves_get_proc_address_and_invokes_dynamic_kernel32_export() {
        // Self-authored PE entry point:
        // GetProcAddress(kernel32, "GetCommandLineW"); call returned pointer.
        let mut bytes = pe32_plus_writable_import_fixture();
        let static_import = b"GetProcAddress\0";
        bytes[0x488..0x490].fill(0);
        bytes[0x502..0x502 + static_import.len()].copy_from_slice(static_import);

        // .idata begins at RVA 0x2000 / file offset 0x400. The export name
        // at file offset 0x540 therefore maps to guest RVA 0x2140.
        bytes[0x540..0x550].copy_from_slice(b"GetCommandLineW\0");

        // mov rcx,0x70000000 ; mov rdx,0x1_4000_2140 ;
        // call [rip+0x1086] ; call rax ; ret.
        let code: [u8; 29] = [
            0x48, 0xB9, 0x00, 0x00, 0x00, 0x70, 0x00, 0x00, 0x00, 0x00,
            0x48, 0xBA, 0x40, 0x21, 0x00, 0x40, 0x01, 0x00, 0x00, 0x00,
            0xFF, 0x15, 0x86, 0x10, 0x00, 0x00,
            0xFF, 0xD0, 0xC3,
        ];
        bytes[0x200..0x200 + code.len()].copy_from_slice(&code);

        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 4 * 1024 * 1024,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        assert_eq!(runtime.install_kernel32_baseline_hle().unwrap(), 20);
        runtime.mark_graphics_ready().unwrap();
        runtime.start().unwrap();

        let report = runtime.load_and_execute_pe32_plus(&bytes, 64).unwrap();
        assert_eq!(report.rax, 0x2_0000_0000);
        assert_eq!(report.final_instruction_pointer, 0x1_4000_101D);
        assert_eq!(runtime.hle_virtual_memory.allocation_count(), 1);

        let memory = runtime.guest_memory().unwrap();
        let mut command_line = [0u8; 64];
        memory.read(report.rax, &mut command_line).unwrap();
        let units = command_line.chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|unit| *unit != 0)
            .collect::<Vec<_>>();
        assert_eq!(String::from_utf16(&units).unwrap(), "C:\\IXR\\Game.exe");

        let mut get_proc_address_iat = [0u8; 8];
        memory.read(0x1_4000_20A0, &mut get_proc_address_iat).unwrap();
        assert_eq!(u64::from_le_bytes(get_proc_address_iat), 0x6000_0140);
        assert_eq!(
            runtime.hle_virtual_memory.main_module_base(),
            Some(0x1_4000_0000),
        );

        runtime.stop().unwrap();
        assert_eq!(runtime.hle_virtual_memory.allocation_count(), 0);
        assert!(runtime.guest_memory().is_none());
    }

    #[test]
    fn kernel32_baseline_install_rejects_shim_region_collision_without_partial_registration() {
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 1024 * 1024,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        runtime.allocate_guest_memory(0x6000_0000, 0x1000).unwrap();

        assert!(matches!(
            runtime.install_kernel32_baseline_hle(),
            Err(RuntimeError::HleShimRegionOverlap {
                address: 0x6000_0000,
                size: 0x1000,
            }),
        ));
        assert!(runtime.hle_registry().is_empty());
        assert!(runtime.hle_shims().is_empty());
        assert!(runtime.hle_functions().is_empty());
        assert_eq!(runtime.guest_memory().unwrap().region_count(), 1);
    }

    #[test]
    fn runtime_executes_virtual_alloc_from_pe_import_and_retains_guest_region() {
        let mut bytes = pe32_plus_writable_import_fixture();
        // Keep only the named import and replace its symbol with VirtualAlloc.
        bytes[0x488..0x490].fill(0);
        bytes[0x502..0x50F].copy_from_slice(b"VirtualAlloc\0");

        // mov rcx,0 ; mov edx,0x1000 ; mov r8d,0x3000 ; mov r9d,4
        // call qword ptr [rip+0x107F] ; ret
        let code = [
            0x48, 0xB9, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xBA, 0x00, 0x10, 0x00, 0x00,
            0x41, 0xB8, 0x00, 0x30, 0x00, 0x00,
            0x41, 0xB9, 0x04, 0x00, 0x00, 0x00,
            0xFF, 0x15, 0x7F, 0x10, 0x00, 0x00,
            0xC3,
        ];
        bytes[0x200..0x200 + code.len()].copy_from_slice(&code);

        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 4 * 1024 * 1024,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        assert_eq!(runtime.install_kernel32_baseline_hle().unwrap(), 20);
        runtime.mark_graphics_ready().unwrap();
        runtime.start().unwrap();

        let report = runtime.load_and_execute_pe32_plus(&bytes, 64).unwrap();
        assert_eq!(report.rax, 0x2_0000_0000);
        assert_eq!(report.final_instruction_pointer, 0x1_4000_1022);
        assert_eq!(runtime.hle_virtual_memory.allocation_count(), 1);
        assert_eq!(runtime.hle_virtual_memory.allocated_bytes(), 0x1000);

        let memory = runtime.guest_memory().unwrap();
        assert!(memory.check_access(
            report.rax, 0x1000, GuestMemoryAccess::Write,
        ).is_ok());
        let mut iat_entry = [0u8; 8];
        memory.read(0x1_4000_20A0, &mut iat_entry).unwrap();
        assert_eq!(u64::from_le_bytes(iat_entry), 0x6000_0070);
        assert_eq!(memory.region_count(), 5);

        runtime.stop().unwrap();
    }

    #[test]
    fn runtime_maps_and_executes_a_synthetic_pe_entry_point() {
        // The PE .text entry point contains self-authored x86-64:
        // mov eax, 42 ; ret. No external imports or game code are involved.
        let mut bytes = pe32_plus_fixture();
        bytes[0x200..0x206].copy_from_slice(&[
            0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3,
        ]);

        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 4 * 1024 * 1024,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        runtime.mark_graphics_ready().unwrap();
        runtime.start().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();
        // Pre-map the normal data and stack regions first. PE mapping must
        // extend the same guest address space rather than requiring it empty.
        runtime.allocate_guest_memory(DEFAULT_GUEST_DATA_BASE, DEFAULT_GUEST_DATA_SIZE).unwrap();
        runtime.guest_memory_mut().unwrap()
            .map_region(&budget, DEFAULT_GUEST_STACK_BASE, DEFAULT_GUEST_STACK_SIZE)
            .unwrap();

        let report = runtime.load_and_execute_pe32_plus(&bytes, 16).unwrap();
        assert_eq!(report.load.image_base, 0x1_4000_0000);
        assert_eq!(report.load.mapped_base, 0x1_4000_0000);
        assert_eq!(report.load.entry_point_rva, 0x1000);
        assert_eq!(report.entry_point, 0x1_4000_1000);
        assert_eq!(report.executable_bytes, 0x300);
        assert_eq!(report.rax, 42);
        assert_eq!(report.final_instruction_pointer, 0x1_4000_1006);

        let memory = runtime.guest_memory().unwrap();
        let mut entry_bytes = [0_u8; 6];
        memory.read(report.entry_point, &mut entry_bytes).unwrap();
        assert_eq!(entry_bytes, [0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3]);
        assert_eq!(memory.region_count(), 3, "PE image, data and stack must share one retained guest address space");
        assert!(memory.check_access(
            report.entry_point, 6, ixr_memory::GuestMemoryAccess::Execute
        ).is_ok());
        assert!(matches!(
            memory.check_access(
                report.entry_point, 6, ixr_memory::GuestMemoryAccess::Write
            ),
            Err(GuestMemoryError::ProtectionViolation { .. })
        ));
        assert_eq!(
            budget.used_bytes(),
            0x2000 + DEFAULT_GUEST_DATA_SIZE + DEFAULT_GUEST_STACK_SIZE
                + 2 + DEFAULT_GUEST_DATA_SIZE / ixr_memory::GUEST_PAGE_SIZE
                + DEFAULT_GUEST_STACK_SIZE / ixr_memory::GUEST_PAGE_SIZE
        );

        runtime.stop().unwrap();
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn runtime_rejects_invalid_pe_before_allocating_guest_memory() {
        let mut runtime = Runtime::new(RuntimeConfig::default());
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();

        assert!(matches!(
            runtime.load_pe32_plus(b"not a PE"),
            Err(RuntimeError::PeImage(PeError::InvalidDosSignature))
        ));
        assert!(runtime.guest_memory().is_none());
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn runtime_enforces_shared_budget_for_pe_image_mapping() {
        let bytes = pe32_plus_fixture();
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 0x1000,
            resource_cache_bytes: 0x100,
        });
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();

        assert!(matches!(
            runtime.load_pe32_plus(&bytes),
            Err(RuntimeError::GuestMemory(GuestMemoryError::Budget(_)))
        ));
        assert!(runtime.guest_memory().is_none());
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn runtime_rejects_rebase_without_relocation_data_and_releases_budget() {
        let bytes = pe32_plus_fixture();
        let mut runtime = Runtime::new(RuntimeConfig::default());
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();

        assert!(matches!(
            runtime.load_pe32_plus_at(&bytes, 0x1_4001_0000),
            Err(RuntimeError::PeMapping(PeMapError::MissingRelocationDirectory))
        ));
        assert!(runtime.guest_memory().is_none());
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn runtime_rejects_guest_memory_before_bootstrap() {
        let mut runtime = Runtime::new(RuntimeConfig::default());
        assert!(matches!(runtime.allocate_guest_memory(0, 1024), Err(RuntimeError::InvalidTransition { .. })));
    }

    #[test]
    fn runtime_loads_decoded_ranges_through_owned_chunk_table_and_lru_cache() {
        use ixr_resource::chunks::{ChunkDescriptor, ResourceCodec};

        const ZLIB_HELLO: [u8; 28] = [
            0x78, 0xda, 0xf3, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0x48, 0x2b, 0xca, 0xcf,
            0x55, 0xf0, 0x8c, 0x08, 0x52, 0xa8, 0xca, 0xc9, 0x4c, 0x52, 0x04, 0x00,
            0x49, 0xc9, 0x06, 0xce,
        ];
        let path = temporary_package_file_with_payload(&ZLIB_HELLO);
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 1024, resource_cache_bytes: 64,
        });
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();
        let package_index = runtime.open_package(&path).unwrap();
        let table_index = runtime.register_chunk_table(
            package_index,
            ixr_resource::ResourceId(7),
            20,
            &[ChunkDescriptor {
                compressed_offset: 0, compressed_size: ZLIB_HELLO.len() as u32,
                decoded_offset: 0, decoded_size: 20, codec: ResourceCodec::Zlib,
            }],
        ).unwrap();
        assert_eq!(runtime.chunk_table_count(), 1);

        let mut output = [0u8; 8];
        let first = runtime.load_decoded_range(package_index, table_index, 6, &mut output).unwrap();
        assert_eq!(&output, b"from IXR");
        assert_eq!(first, DecodedRangeRead { bytes_read: 8, cache_hits: 0, cache_insertions: 1 });

        output.fill(0);
        let second = runtime.load_decoded_range(package_index, table_index, 6, &mut output).unwrap();
        assert_eq!(&output, b"from IXR");
        assert_eq!(second, DecodedRangeRead { bytes_read: 8, cache_hits: 1, cache_insertions: 0 });
        assert!(budget.used_bytes() > 0);

        runtime.stop().unwrap();
        assert_eq!(runtime.chunk_table_count(), 0);
        assert_eq!(budget.used_bytes(), 0);
        drop(runtime);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn runtime_rejects_chunk_table_for_unknown_package_or_resource() {
        use ixr_resource::chunks::{ChunkDescriptor, ResourceCodec};

        let path = temporary_package_file();
        let mut runtime = Runtime::new(RuntimeConfig::default());
        runtime.bootstrap().unwrap();
        assert!(matches!(
            runtime.register_chunk_table(0, ixr_resource::ResourceId(7), 4, &[ChunkDescriptor {
                compressed_offset: 0, compressed_size: 4, decoded_offset: 0, decoded_size: 4, codec: ResourceCodec::Stored,
            }]),
            Err(RuntimeError::PackageIndexOutOfBounds { index: 0 })
        ));
        let package_index = runtime.open_package(&path).unwrap();
        assert!(matches!(
            runtime.register_chunk_table(package_index, ixr_resource::ResourceId(99), 4, &[]),
            Err(RuntimeError::ResourceStream(StreamError::ResourceNotFound(ixr_resource::ResourceId(99))))
        ));
        runtime.stop().unwrap();
        drop(runtime);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn runtime_executes_x86_64_code_loaded_from_a_package_resource() {
        // mov ebx,0x1000 ; mov eax,42 ; mov [rbx],eax ; ret.
        // Self-authored fixture proves CPU writes reach Runtime-owned memory.
        let program = [
            0xBB, 0x00, 0x10, 0x00, 0x00,
            0xB8, 0x2A, 0x00, 0x00, 0x00,
            0x89, 0x03,
            0xC3,
        ];
        let path = temporary_package_file_with_payload(&program);
        let mut runtime = Runtime::new(RuntimeConfig {
            memory_budget_bytes: 4 * 1024 * 1024, resource_cache_bytes: 128,
        });
        runtime.bootstrap().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();
        let package_index = runtime.open_package(&path).unwrap();
        runtime.mark_graphics_ready().unwrap();
        runtime.start().unwrap();

        let before = budget.used_bytes();
        let report = runtime.execute_x86_64_resource(
            package_index, ixr_resource::ResourceId(7), 16,
        ).unwrap();

        assert_eq!(report.rax, 42);
        assert_eq!(report.program_bytes, program.len());
        assert_eq!(report.final_instruction_pointer, DEFAULT_GUEST_CODE_BASE + program.len() as u64);
        let mut guest_value = [0_u8; 4];
        runtime.guest_memory().unwrap().read(0x1000, &mut guest_value).unwrap();
        assert_eq!(u32::from_le_bytes(guest_value), 42, "CPU memory writes must be visible in Runtime's retained address space");
        let after_first_execution = budget.used_bytes();
        assert!(after_first_execution > before, "Runtime should retain its mapped data and stack regions");
        assert_eq!(runtime.guest_memory().unwrap().region_count(), 3);

        let second = runtime.execute_x86_64_resource(
            package_index, ixr_resource::ResourceId(7), 16,
        ).unwrap();
        assert_eq!(second.rax, 42);
        assert_eq!(budget.used_bytes(), after_first_execution, "repeated execution should reuse mapped guest regions");

        runtime.stop().unwrap();
        assert_eq!(budget.used_bytes(), 0);
        drop(runtime);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn runtime_requires_running_state_before_guest_execution() {
        let program = [0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3];
        let path = temporary_package_file_with_payload(&program);
        let mut runtime = Runtime::new(RuntimeConfig::default());
        runtime.bootstrap().unwrap();
        let package_index = runtime.open_package(&path).unwrap();

        assert!(matches!(
            runtime.execute_x86_64_resource(package_index, ixr_resource::ResourceId(7), 16),
            Err(RuntimeError::InvalidTransition { from: RuntimeState::Ready, to: RuntimeState::Running })
        ));

        runtime.stop().unwrap();
        drop(runtime);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn runtime_rejects_package_open_before_bootstrap() {
        let path = temporary_package_file();
        let mut runtime = Runtime::new(RuntimeConfig::default());
        assert!(matches!(
            runtime.open_package(&path),
            Err(RuntimeError::InvalidTransition { from: RuntimeState::Created, to: RuntimeState::Ready })
        ));
        drop(runtime);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn stop_releases_bootstrap_owned_subsystems() {
        let mut runtime = Runtime::new(RuntimeConfig::default());
        runtime.bootstrap().unwrap();
        runtime.mark_graphics_ready().unwrap();
        runtime.start().unwrap();
        let budget = runtime.memory_budget().unwrap().clone();
        runtime.stop().unwrap();
        assert_eq!(runtime.status().state, RuntimeState::Stopped);
        assert_eq!(budget.used_bytes(), 0, "Runtime shutdown must release every owned reservation");
        assert!(runtime.memory_budget().is_none());
        assert!(runtime.resource_cache().is_none());
        assert_eq!(runtime.package_count(), 0);
    }
}
