//! IXR runtime lifecycle and bootstrap primitives.
//!
//! Bootstrap is deliberately conservative: it creates shared memory accounting
//! and the resource cache, validates CPU subsystem availability, and leaves the
//! platform graphics device to the iOS bridge. It is not a game loader.

use ixr_memory::MemoryBudget;
use ixr_resource::stream::{PackageReader, StreamError};
use ixr_resource::ChunkCache;
use std::fs::File;
use std::path::Path;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeError {
    InvalidConfig(&'static str),
    InvalidTransition { from: RuntimeState, to: RuntimeState },
    GraphicsNotReady,
    ResourceStream(StreamError),
}

impl core::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "invalid runtime config: {message}"),
            Self::InvalidTransition { from, to } => write!(f, "invalid runtime transition: {from:?} -> {to:?}"),
            Self::GraphicsNotReady => f.write_str("graphics subsystem is not ready"),
            Self::ResourceStream(error) => write!(f, "resource package error: {error}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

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

/// Bootstrap-owned state. Platform graphics ownership is added by the iOS layer.
#[derive(Debug)]
pub struct Runtime {
    config: RuntimeConfig,
    status: RuntimeStatus,
    memory_budget: Option<MemoryBudget>,
    resource_cache: Option<ChunkCache>,
    packages: Vec<PackageReader<File>>,
}

impl Runtime {
    pub const fn new(config: RuntimeConfig) -> Self {
        Self {
            config,
            status: RuntimeStatus::new(),
            memory_budget: None,
            resource_cache: None,
            packages: Vec::new(),
        }
    }

    pub fn status(&self) -> RuntimeStatus { self.status }

    pub fn config(&self) -> RuntimeConfig { self.config }

    pub fn memory_budget(&self) -> Option<&MemoryBudget> { self.memory_budget.as_ref() }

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

    /// Mutable access to a runtime-owned package reader for bounded chunk reads.
    pub fn package_reader_mut(&mut self, index: usize) -> Option<&mut PackageReader<File>> {
        self.packages.get_mut(index)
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
        self.packages.clear();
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

    fn temporary_package_file() -> std::path::PathBuf {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ixr-runtime-package-{}-{}.ixrp",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));
        let mut bytes = vec![0u8; 16 + 24 + 4];
        bytes[0..4].copy_from_slice(b"IXRP");
        bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&16u32.to_le_bytes());
        bytes[16..24].copy_from_slice(&7u64.to_le_bytes());
        bytes[24..32].copy_from_slice(&40u64.to_le_bytes());
        bytes[32..40].copy_from_slice(&4u64.to_le_bytes());
        bytes[40..44].copy_from_slice(b"data");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(&bytes).unwrap();
        path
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
        runtime.stop().unwrap();
        assert_eq!(runtime.status().state, RuntimeState::Stopped);
        assert!(runtime.memory_budget().is_none());
        assert!(runtime.resource_cache().is_none());
        assert_eq!(runtime.package_count(), 0);
    }
}
