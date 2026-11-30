//! Minimal C ABI boundary for the iOS IXR runtime.
//! Diagnostics validate bootstrap and platform graphics; no game code is executed.

use core::ffi::{c_char, CStr};
use core::{ptr, slice};
use ixr_core::{Runtime, RuntimeConfig};

#[cfg(target_os = "ios")]
use ixr_graphics::{
    BufferDescriptor, BufferUsage, BudgetedBuffer, BudgetedTexture, GraphicsDevice,
    MetalBackend, MetalBuffer, MetalTexture, TextureDescriptor, TextureFormat,
    TextureUsage,
};

#[unsafe(no_mangle)]
pub extern "C" fn ixr_ffi_abi_version() -> u32 { 1 }

#[unsafe(no_mangle)]
pub extern "C" fn ixr_ffi_ping() -> u32 { 0x49585231 }

/// Read-only RPF9 header inspection through the C ABI.
///
/// Status codes: 0 valid header, 1 truncated input, 2 invalid magic,
/// 3 null input pointer, 4 output header buffer missing/too small.
/// Only the fixed 64-byte header and four-byte magic are validated.
/// Raw bytes are copied out unchanged; field semantics are not interpreted.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_rpf9_inspect_header(
    input: *const u8,
    input_len: usize,
    raw_header_out: *mut u8,
    raw_header_capacity: usize,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if input.is_null() {
        write_message(message_out, message_capacity, "RPF9 header inspection failed: null input");
        return 3;
    }
    if raw_header_out.is_null() || raw_header_capacity < ixr_loader::rpf9::RPF9_HEADER_SIZE {
        write_message(message_out, message_capacity, "RPF9 header inspection failed: output buffer must be at least 64 bytes");
        return 4;
    }
    let bytes = unsafe { slice::from_raw_parts(input, input_len) };
    match ixr_loader::rpf9::Rpf9Header::parse(bytes) {
        Ok(header) => {
            let raw = header.as_bytes();
            unsafe { ptr::copy_nonoverlapping(raw.as_ptr(), raw_header_out, raw.len()); }
            let hex = raw.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(" ");
            write_message(message_out, message_capacity, &format!(
                "RPF9 HEADER PASS | size=64 | magic={:02X} {:02X} {:02X} {:02X} | raw_header={hex} | fields=raw_only",
                raw[0], raw[1], raw[2], raw[3]
            ));
            0
        }
        Err(ixr_loader::rpf9::Rpf9HeaderError::HeaderTooShort { actual }) => {
            write_message(message_out, message_capacity, &format!(
                "RPF9 HEADER FAIL | truncated | expected=64 | actual={actual}"
            ));
            1
        }
        Err(ixr_loader::rpf9::Rpf9HeaderError::InvalidMagic { actual }) => {
            write_message(message_out, message_capacity, &format!(
                "RPF9 HEADER FAIL | invalid_magic={:02X} {:02X} {:02X} {:02X}",
                actual[0], actual[1], actual[2], actual[3]
            ));
            2
        }
    }
}


/// Returns a conservative RPF9 byte-region inventory from the archive's
/// physical file size. It classifies only [0, 64) as the fixed header and
/// leaves [64, file_size) opaque; no disputed TOC field is interpreted.
///
/// Status codes: 0 success, 1 file smaller than 64 bytes, 3 null output pointer.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_rpf9_inspect_regions(
    file_size: u64,
    header_offset_out: *mut u64,
    header_length_out: *mut u64,
    remainder_offset_out: *mut u64,
    remainder_length_out: *mut u64,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if header_offset_out.is_null()
        || header_length_out.is_null()
        || remainder_offset_out.is_null()
        || remainder_length_out.is_null()
    {
        write_message(
            message_out,
            message_capacity,
            "RPF9 region inventory failed: null output pointer",
        );
        return 3;
    }

    match ixr_loader::rpf9::Rpf9RegionMap::from_file_size(file_size) {
        Ok(map) => {
            let (remainder_offset, remainder_length) = map
                .opaque_remainder
                .map(|region| (region.offset, region.length))
                .unwrap_or((0, 0));

            unsafe {
                ptr::write(header_offset_out, map.header.offset);
                ptr::write(header_length_out, map.header.length);
                ptr::write(remainder_offset_out, remainder_offset);
                ptr::write(remainder_length_out, remainder_length);
            }

            let message = if map.opaque_remainder.is_some() {
                format!(
                    "RPF9 REGION MAP PASS | header=[0,64) | opaque_remainder=[64,{file_size}) | opaque_bytes={remainder_length} | TOC_boundary=UNKNOWN | classification=UNCLASSIFIED"
                )
            } else {
                "RPF9 REGION MAP PASS | header=[0,64) | opaque_remainder=EMPTY | TOC_boundary=UNKNOWN | classification=UNCLASSIFIED".to_string()
            };
            write_message(message_out, message_capacity, &message);
            0
        }
        Err(ixr_loader::rpf9::Rpf9RegionMapError::FileSmallerThanHeader { file_size }) => {
            write_message(
                message_out,
                message_capacity,
                &format!(
                    "RPF9 REGION MAP FAIL | file_too_small | expected_at_least=64 | actual={file_size}"
                ),
            );
            1
        }
    }
}

fn write_message(out: *mut c_char, capacity: usize, message: &str) {
    if out.is_null() || capacity == 0 { return; }
    let bytes = message.as_bytes();
    let copy_len = bytes.len().min(capacity.saturating_sub(1));
    // Caller guarantees a writable buffer of the stated capacity.
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), copy_len);
        *out.add(copy_len) = 0;
    }
}

/// Runs a complete bootstrap-to-start smoke test.
/// Returns 0 success, 1 graphics unavailable, 2 bootstrap/runtime error, 3 non-iOS.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_smoke_test(message_out: *mut c_char, message_capacity: usize) -> i32 {
    let mut runtime = Runtime::new(RuntimeConfig::conservative_mobile());
    if let Err(error) = runtime.bootstrap() {
        write_message(message_out, message_capacity, &format!("Runtime bootstrap FAILED: {error}"));
        return 2;
    }

    let bootstrap_status = runtime.status();
    let bootstrap_report = format!(
        "Bootstrap: PASS | state={:?} | memory={} | resources={} | cpu={} | graphics={}",
        bootstrap_status.state, bootstrap_status.memory_ready, bootstrap_status.resources_ready,
        bootstrap_status.cpu_ready, bootstrap_status.graphics_ready
    );

    #[cfg(target_os = "ios")]
    {
        let backend = match MetalBackend::new() {
            Ok(backend) => backend,
            Err(error) => {
                write_message(message_out, message_capacity, &format!("{bootstrap_report}\nMetal: FAILED | {error}"));
                let _ = runtime.stop();
                return 1;
            }
        };
        if let Err(error) = runtime.mark_graphics_ready().and_then(|_| runtime.start()) {
            write_message(message_out, message_capacity, &format!("{bootstrap_report}\nMetal: READY | device={}\nRuntime start: FAILED | {error}", backend.name()));
            let _ = runtime.stop();
            return 2;
        }
        let status = runtime.status();
        let report = format!(
            "{bootstrap_report}\nMetal: READY | device={}\nRuntime start: PASS | state={:?}\nGame execution: NOT IMPLEMENTED",
            backend.name(), status.state
        );
        let _ = runtime.stop();
        write_message(message_out, message_capacity, &report);
        0
    }

    #[cfg(not(target_os = "ios"))]
    {
        write_message(message_out, message_capacity, &format!("{bootstrap_report}\nGraphics: iOS-only smoke test\nRuntime start: NOT RUN"));
        let _ = runtime.stop();
        3
    }
}

/// Rust-owned Metal render/readback validation. Call from a background thread.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_metal_diagnostic(message_out: *mut c_char, message_capacity: usize) -> i32 {
    #[cfg(target_os = "ios")]
    {
        let backend = match MetalBackend::new() {
            Ok(backend) => backend,
            Err(error) => {
                let message = error.to_string();
                if message.contains("Metal is unavailable on this device") {
                    write_message(message_out, message_capacity, &message);
                    return 1;
                }
                write_message(message_out, message_capacity, &message);
                return 2;
            }
        };

        match backend.validate_test_triangle(64, 64) {
            Ok(validation) => {
                let message = format!(
                    "Rust Metal PASS | device={} | size={}x{} | clear={:?} | center={:?}",
                    backend.name(), validation.width, validation.height,
                    validation.clear_pixel_bgra8, validation.center_pixel_bgra8
                );
                write_message(message_out, message_capacity, &message);
                0
            }
            Err(error) => {
                write_message(message_out, message_capacity, &error.to_string());
                2
            }
        }
    }

    #[cfg(not(target_os = "ios"))]
    {
        write_message(message_out, message_capacity, "Rust Metal diagnostic is iOS-only");
        3
    }
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::*;

    fn temporary_rpf9_file(payload: &[u8]) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ixr-ffi-rpf9-{}-{}.rpf9",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));
        let mut bytes = vec![0u8; 64 + payload.len()];
        bytes[..4].copy_from_slice(&ixr_loader::rpf9::RPF9_MAGIC);
        bytes[64..].copy_from_slice(payload);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn rpf9_runtime_ffi_opens_and_reads_bounded_opaque_bytes() {
        let path = temporary_rpf9_file(b"opaque-ffi-test");
        let handle = ixr_runtime_create();
        assert!(!handle.is_null());
        let controller = unsafe { &mut *handle };
        controller.runtime.bootstrap().unwrap();
        controller.runtime.mark_graphics_ready().unwrap();
        controller.runtime.start().unwrap();

        let path_c = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        let mut index = u32::MAX;
        let mut file_size = 0u64;
        let mut opaque_offset = 0u64;
        let mut opaque_length = 0u64;
        let mut message = [0_i8; 512];
        let open_status = ixr_runtime_open_rpf9_archive(
            handle,
            path_c.as_ptr(),
            &mut index,
            &mut file_size,
            &mut opaque_offset,
            &mut opaque_length,
            message.as_mut_ptr(),
            message.len(),
        );
        assert_eq!(open_status, 0);
        assert_eq!(index, 0);
        assert_eq!(file_size, 64 + b"opaque-ffi-test".len() as u64);
        assert_eq!((opaque_offset, opaque_length), (64, b"opaque-ffi-test".len() as u64));
        assert!(unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap().contains("TOC=UNPARSED"));

        let mut output = [0u8; 6];
        let mut bytes_read = usize::MAX;
        let read_status = ixr_runtime_read_rpf9_opaque_range(
            handle,
            index,
            64,
            output.as_mut_ptr(),
            output.len(),
            &mut bytes_read,
            message.as_mut_ptr(),
            message.len(),
        );
        assert_eq!(read_status, 0);
        assert_eq!(bytes_read, output.len());
        assert_eq!(&output, b"opaque");

        assert_eq!(
            ixr_runtime_read_rpf9_opaque_range(
                handle, index, 0, output.as_mut_ptr(), output.len(),
                &mut bytes_read, message.as_mut_ptr(), message.len(),
            ),
            2,
        );
        assert_eq!(
            ixr_runtime_read_rpf9_opaque_range(
                handle, index, 64, ptr::null_mut(), 2 * 1024 * 1024,
                &mut bytes_read, message.as_mut_ptr(), message.len(),
            ),
            2,
        );

        let mut stop_message = [0_i8; 512];
        assert_eq!(ixr_runtime_stop(handle, stop_message.as_mut_ptr(), stop_message.len()), 0);
        ixr_runtime_destroy(handle);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rpf9_signature_scan_ffi_reports_candidates_and_respects_limits() {
        let mut payload = vec![0x55; 32];
        payload[2..6].copy_from_slice(&ixr_loader::rpf9::RPF9_MAGIC);
        payload[11] = 0x78;
        payload[12] = 0x9C;
        let path = temporary_rpf9_file(&payload);
        let handle = ixr_runtime_create();
        assert!(!handle.is_null());
        let controller = unsafe { &mut *handle };
        controller.runtime.bootstrap().unwrap();
        controller.runtime.mark_graphics_ready().unwrap();
        controller.runtime.start().unwrap();

        let path_c = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        let mut archive_index = u32::MAX;
        let mut file_size = 0u64;
        let mut opaque_offset = 0u64;
        let mut opaque_length = 0u64;
        let mut message = [0_i8; 512];
        assert_eq!(
            ixr_runtime_open_rpf9_archive(
                handle, path_c.as_ptr(), &mut archive_index, &mut file_size,
                &mut opaque_offset, &mut opaque_length, message.as_mut_ptr(), message.len(),
            ),
            0,
        );

        let mut candidates = [IXRRpf9SignatureCandidate::default(); 16];
        let mut candidate_count = 0usize;
        let mut bytes_scanned = 0u64;
        let mut truncated = 0u8;
        let status = ixr_runtime_scan_rpf9_signatures(
            handle,
            archive_index,
            1024,
            8,
            candidates.as_mut_ptr(),
            candidates.len(),
            &mut candidate_count,
            &mut bytes_scanned,
            &mut truncated,
            message.as_mut_ptr(),
            message.len(),
        );
        assert_eq!(status, 0);
        assert_eq!(bytes_scanned, payload.len() as u64);
        assert_eq!(truncated, 0);
        assert!(candidates[..candidate_count].contains(&IXRRpf9SignatureCandidate {
            offset: 66,
            kind: 1,
        }));
        assert!(candidates[..candidate_count].contains(&IXRRpf9SignatureCandidate {
            offset: 75,
            kind: 2,
        }));

        assert_eq!(
            ixr_runtime_scan_rpf9_signatures(
                handle, archive_index, 1024, 8, ptr::null_mut(), 1,
                &mut candidate_count, &mut bytes_scanned, &mut truncated,
                message.as_mut_ptr(), message.len(),
            ),
            3,
        );
        assert_eq!(
            ixr_runtime_scan_rpf9_signatures(
                handle, archive_index, 1024, 8, ptr::null_mut(), 0,
                &mut candidate_count, &mut bytes_scanned, &mut truncated,
                message.as_mut_ptr(), message.len(),
            ),
            0,
        );
        assert_eq!(truncated, 1, "zero candidate capacity must report omitted hits");

        let mut stop_message = [0_i8; 512];
        assert_eq!(ixr_runtime_stop(handle, stop_message.as_mut_ptr(), stop_message.len()), 0);
        ixr_runtime_destroy(handle);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn non_ios_diagnostic_reports_platform_status_and_message() {
        let mut buffer = [0_i8; 64];
        let status = ixr_metal_diagnostic(buffer.as_mut_ptr(), buffer.len());
        assert_eq!(status, 3);
        let message = unsafe { core::ffi::CStr::from_ptr(buffer.as_ptr()) };
        assert_eq!(message.to_str().unwrap(), "Rust Metal diagnostic is iOS-only");
    }

    #[test]
    fn rpf9_header_ffi_validates_and_copies_raw_header() {
        let mut input = [0u8; 64];
        input[..4].copy_from_slice(&ixr_loader::rpf9::RPF9_MAGIC);
        for (index, byte) in input.iter_mut().enumerate().skip(4) {
            *byte = (index * 7 % 256) as u8;
        }
        let mut raw = [0u8; 64];
        let mut message = [0_i8; 512];
        let status = ixr_rpf9_inspect_header(
            input.as_ptr(), input.len(), raw.as_mut_ptr(), raw.len(),
            message.as_mut_ptr(), message.len(),
        );
        assert_eq!(status, 0);
        assert_eq!(raw, input);
        let text = unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap();
        assert!(text.contains("RPF9 HEADER PASS"));
        assert!(text.contains("fields=raw_only"));
    }

    #[test]
    fn rpf9_header_ffi_reports_truncated_and_invalid_magic() {
        let mut valid = ixr_loader::rpf9::RPF9_MAGIC.to_vec();
        valid.extend_from_slice(&[0u8; 60]);
        let mut raw = [0u8; 64];
        let mut message = [0_i8; 256];
        let truncated = ixr_rpf9_inspect_header(
            valid.as_ptr(), 63, raw.as_mut_ptr(), raw.len(),
            message.as_mut_ptr(), message.len(),
        );
        assert_eq!(truncated, 1);
        let text = unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap();
        assert!(text.contains("truncated"));
        let mut invalid = valid;
        invalid[..4].copy_from_slice(b"RPF7");
        let invalid_status = ixr_rpf9_inspect_header(
            invalid.as_ptr(), invalid.len(), raw.as_mut_ptr(), raw.len(),
            message.as_mut_ptr(), message.len(),
        );
        assert_eq!(invalid_status, 2);
        let text = unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap();
        assert!(text.contains("invalid_magic"));
    }

    #[test]
    fn rpf9_region_ffi_returns_header_and_opaque_remainder_without_guessing_toc() {
        let mut header_offset = u64::MAX;
        let mut header_length = u64::MAX;
        let mut remainder_offset = u64::MAX;
        let mut remainder_length = u64::MAX;
        let mut message = [0_i8; 256];
        let status = ixr_rpf9_inspect_regions(
            4096,
            &mut header_offset,
            &mut header_length,
            &mut remainder_offset,
            &mut remainder_length,
            message.as_mut_ptr(),
            message.len(),
        );
        assert_eq!(status, 0);
        assert_eq!((header_offset, header_length), (0, 64));
        assert_eq!((remainder_offset, remainder_length), (64, 4032));
        let text = unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap();
        assert!(text.contains("TOC_boundary=UNKNOWN"));
        assert!(text.contains("classification=UNCLASSIFIED"));
    }

    #[test]
    fn rpf9_region_ffi_rejects_short_files_and_null_outputs() {
        let mut header_offset = 0;
        let mut header_length = 0;
        let mut remainder_offset = 0;
        let mut remainder_length = 0;
        let mut message = [0_i8; 256];
        let short_status = ixr_rpf9_inspect_regions(
            63,
            &mut header_offset,
            &mut header_length,
            &mut remainder_offset,
            &mut remainder_length,
            message.as_mut_ptr(),
            message.len(),
        );
        assert_eq!(short_status, 1);
        let text = unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap();
        assert!(text.contains("file_too_small"));

        assert_eq!(
            ixr_rpf9_inspect_regions(
                64,
                ptr::null_mut(),
                &mut header_length,
                &mut remainder_offset,
                &mut remainder_length,
                message.as_mut_ptr(),
                message.len(),
            ),
            3,
        );
    }

    #[test]
    fn rpf9_header_ffi_rejects_null_and_small_output() {
        let mut raw = [0u8; 64];
        let mut message = [0_i8; 256];
        assert_eq!(
            ixr_rpf9_inspect_header(
                ptr::null(), 64, raw.as_mut_ptr(), raw.len(),
                message.as_mut_ptr(), message.len(),
            ),
            3,
        );
        let mut valid = ixr_loader::rpf9::RPF9_MAGIC.to_vec();
        valid.extend_from_slice(&[0u8; 60]);
        assert_eq!(
            ixr_rpf9_inspect_header(
                valid.as_ptr(), valid.len(), raw.as_mut_ptr(), 63,
                message.as_mut_ptr(), message.len(),
            ),
            4,
        );
    }

    #[test]
    fn diagnostic_handles_null_and_zero_capacity_output_buffers() {
        assert_eq!(ixr_metal_diagnostic(ptr::null_mut(), 0), 3);
        let mut zero_capacity = [0_i8; 1];
        assert_eq!(ixr_metal_diagnostic(zero_capacity.as_mut_ptr(), 0), 3);
        assert_eq!(zero_capacity[0], 0);
    }

    #[test]
    fn runtime_smoke_test_bootstraps_on_non_ios_and_reports_platform_limit() {
        let mut buffer = [0_i8; 256];
        let status = ixr_runtime_smoke_test(buffer.as_mut_ptr(), buffer.len());
        assert_eq!(status, 3);
        let message = unsafe { core::ffi::CStr::from_ptr(buffer.as_ptr()) }.to_str().unwrap();
        assert!(message.contains("Bootstrap: PASS"));
        assert!(message.contains("memory=true"));
        assert!(message.contains("resources=true"));
        assert!(message.contains("cpu=true"));
        assert!(message.contains("iOS-only"));
    }
}

/// Retained diagnostic allocations used to prove persistent GPU resource
/// accounting and explicit release. Payload sizes are estimates, not driver metrics.
#[cfg(target_os = "ios")]
struct RuntimeGpuProbeResources {
    texture: BudgetedTexture<MetalTexture>,
    buffer: BudgetedBuffer<MetalBuffer>,
}

/// Persistent controller handle used by the iOS UI. This is a lifecycle shell,
/// not a game execution engine.
pub struct IXRRuntimeHandle {
    runtime: Runtime,
    #[cfg(target_os = "ios")]
    graphics: Option<GraphicsDevice<MetalBackend>>,
    #[cfg(target_os = "ios")]
    gpu_probe_resources: Vec<RuntimeGpuProbeResources>,
}

#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_create() -> *mut IXRRuntimeHandle {
    Box::into_raw(Box::new(IXRRuntimeHandle {
        runtime: Runtime::new(RuntimeConfig::conservative_mobile()),
        #[cfg(target_os = "ios")]
        graphics: None,
        #[cfg(target_os = "ios")]
        gpu_probe_resources: Vec::new(),
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_start(handle: *mut IXRRuntimeHandle, message_out: *mut c_char, message_capacity: usize) -> i32 {
    if handle.is_null() { write_message(message_out, message_capacity, "Runtime handle is null"); return 2; }
    let controller = unsafe { &mut *handle };
    if controller.runtime.status().state == ixr_core::RuntimeState::Created {
        if let Err(error) = controller.runtime.bootstrap() {
            write_message(message_out, message_capacity, &format!("Bootstrap failed: {error}")); return 2;
        }
    }
    #[cfg(target_os = "ios")]
    {
        let budget = match controller.runtime.memory_budget() {
            Some(budget) => budget.clone(),
            None => {
                write_message(message_out, message_capacity, "Runtime memory budget is unavailable after bootstrap");
                return 2;
            }
        };
        if controller.graphics.is_none() {
            match MetalBackend::new() {
                Ok(backend) => controller.graphics = Some(GraphicsDevice::new(backend, budget)),
                Err(error) => { write_message(message_out, message_capacity, &format!("Metal initialization failed: {error}")); return 1; }
            }
        }
        if !controller.runtime.status().graphics_ready {
            if let Err(error) = controller.runtime.mark_graphics_ready() {
                controller.graphics = None;
                write_message(message_out, message_capacity, &format!("Graphics-ready transition failed: {error}")); return 2;
            }
        }
        if let Err(error) = controller.runtime.start() {
            controller.graphics = None;
            write_message(message_out, message_capacity, &format!("Runtime start failed: {error}")); return 2;
        }
        let graphics = controller.graphics.as_ref().expect("Metal device initialized above");
        write_message(message_out, message_capacity, &format!(
            "Runtime RUNNING | Metal device={} | shared budget={} bytes | game execution not implemented",
            graphics.backend().name(), graphics.budget().limit_bytes()
        ));
        0
    }
    #[cfg(not(target_os = "ios"))]
    {
        write_message(message_out, message_capacity, "Runtime bootstrap completed; graphics startup is iOS-only");
        3
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_stop(handle: *mut IXRRuntimeHandle, message_out: *mut c_char, message_capacity: usize) -> i32 {
    if handle.is_null() { write_message(message_out, message_capacity, "Runtime handle is null"); return 2; }
    let controller = unsafe { &mut *handle };
    // Keep a lightweight clone of the shared counter so shutdown can report
    // whether every Runtime-owned reservation was returned after teardown.
    let budget_snapshot = controller.runtime.memory_budget().cloned();
    let budget_before_stop = budget_snapshot.as_ref().map_or(0, |budget| budget.used_bytes());

    // Release retained GPU objects before dropping the backend and before
    // Runtime releases the shared budget.
    #[cfg(target_os = "ios")]
    {
        controller.gpu_probe_resources.clear();
        controller.graphics = None;
    }
    if matches!(controller.runtime.status().state, ixr_core::RuntimeState::Running | ixr_core::RuntimeState::Ready) {
        if let Err(error) = controller.runtime.stop() {
            write_message(message_out, message_capacity, &format!("Runtime stop failed: {error}")); return 2;
        }
    }
    let budget_after_stop = budget_snapshot.as_ref().map_or(0, |budget| budget.used_bytes());
    write_message(
        message_out,
        message_capacity,
        &format!(
            "Runtime STOPPED | owned bootstrap resources released | budget_before_stop={} | budget_after_stop={}",
            budget_before_stop,
            budget_after_stop
        ),
    );
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_status(handle: *const IXRRuntimeHandle, message_out: *mut c_char, message_capacity: usize) -> i32 {
    if handle.is_null() { write_message(message_out, message_capacity, "Runtime handle is null"); return 2; }
    let controller = unsafe { &*handle };
    let status = controller.runtime.status();
    let report = format!("state={:?} | memory={} | resources={} | cpu={} | graphics={}", status.state, status.memory_ready, status.resources_ready, status.cpu_ready, status.graphics_ready);
    write_message(message_out, message_capacity, &report);
    0
}

/// Opens a file-backed IXRP package through the persistent Runtime.
/// path must be a valid NUL-terminated UTF-8 path and package_index_out writable.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_open_package(
    handle: *mut IXRRuntimeHandle,
    path: *const c_char,
    package_index_out: *mut u32,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() || path.is_null() || package_index_out.is_null() {
        write_message(message_out, message_capacity, "Runtime handle, package path, and package index output are required");
        return 2;
    }
    let path = match unsafe { CStr::from_ptr(path) }.to_str() {
        Ok(path) => path,
        Err(_) => {
            write_message(message_out, message_capacity, "Package path is not valid UTF-8");
            return 2;
        }
    };
    let controller = unsafe { &mut *handle };
    match controller.runtime.open_package(path) {
        Ok(index) => {
            let Ok(index_u32) = u32::try_from(index) else {
                write_message(message_out, message_capacity, "Package index exceeds C ABI range");
                return 2;
            };
            unsafe { *package_index_out = index_u32; }
            write_message(
                message_out,
                message_capacity,
                &format!("PACKAGE OPENED | index={} | packages={}", index, controller.runtime.package_count()),
            );
            0
        }
        Err(error) => {
            write_message(message_out, message_capacity, &format!("Package open failed: {error}"));
            2
        }
    }
}


/// Opens a local RPF9 file through the persistent Runtime without loading the
/// archive into memory. Outputs its index, physical file size, and the
/// conservative opaque range (which is not a decoded TOC or payload map).
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_open_rpf9_archive(
    handle: *mut IXRRuntimeHandle,
    path: *const c_char,
    archive_index_out: *mut u32,
    file_size_out: *mut u64,
    opaque_offset_out: *mut u64,
    opaque_length_out: *mut u64,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null()
        || path.is_null()
        || archive_index_out.is_null()
        || file_size_out.is_null()
        || opaque_offset_out.is_null()
        || opaque_length_out.is_null()
    {
        write_message(
            message_out,
            message_capacity,
            "Runtime handle, RPF9 path, and all output pointers are required",
        );
        return 2;
    }

    let path = match unsafe { CStr::from_ptr(path) }.to_str() {
        Ok(path) => path,
        Err(_) => {
            write_message(message_out, message_capacity, "RPF9 path is not valid UTF-8");
            return 2;
        }
    };

    let controller = unsafe { &mut *handle };
    match controller.runtime.open_rpf9_archive(path) {
        Ok(index) => {
            let Ok(index_u32) = u32::try_from(index) else {
                write_message(message_out, message_capacity, "RPF9 archive index exceeds C ABI range");
                return 2;
            };
            let Some(regions) = controller.runtime.rpf9_archive_regions(index) else {
                write_message(message_out, message_capacity, "RPF9 archive region metadata is unavailable");
                return 2;
            };
            let (opaque_offset, opaque_length) = regions
                .opaque_remainder
                .map(|region| (region.offset, region.length))
                .unwrap_or((0, 0));

            unsafe {
                *archive_index_out = index_u32;
                *file_size_out = regions.file_size;
                *opaque_offset_out = opaque_offset;
                *opaque_length_out = opaque_length;
            }

            write_message(
                message_out,
                message_capacity,
                &format!(
                    "RPF9 OPENED READ-ONLY | index={index} | file_size={} | header=64 | opaque_offset={opaque_offset} | opaque_length={opaque_length} | TOC=UNPARSED",
                    regions.file_size
                ),
            );
            0
        }
        Err(error) => {
            write_message(message_out, message_capacity, &format!("RPF9 open failed: {error}"));
            2
        }
    }
}

/// Reads a bounded raw range from an opened RPF9 archive's opaque remainder.
/// No allocation is performed inside this ABI function. The caller supplies
/// the output buffer; requests are capped at 1 MiB per call.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_read_rpf9_opaque_range(
    handle: *mut IXRRuntimeHandle,
    archive_index: u32,
    offset: u64,
    output_buffer: *mut u8,
    output_capacity: usize,
    bytes_read_out: *mut usize,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    const MAX_READ_BYTES: usize = 1024 * 1024;

    if handle.is_null() || bytes_read_out.is_null() || (output_capacity > 0 && output_buffer.is_null()) {
        write_message(
            message_out,
            message_capacity,
            "Runtime handle, bytes-read output, and non-empty output buffer are required",
        );
        return 2;
    }
    if output_capacity > MAX_READ_BYTES {
        write_message(
            message_out,
            message_capacity,
            "RPF9 read capacity exceeds the 1 MiB per-call limit",
        );
        return 2;
    }

    let output: &mut [u8] = if output_capacity == 0 {
        &mut []
    } else {
        unsafe { slice::from_raw_parts_mut(output_buffer, output_capacity) }
    };

    let controller = unsafe { &mut *handle };
    match controller.runtime.read_rpf9_opaque_range(archive_index as usize, offset, output) {
        Ok(bytes_read) => {
            unsafe { *bytes_read_out = bytes_read; }
            write_message(
                message_out,
                message_capacity,
                &format!("RPF9 RANGE READ PASS | offset={offset:#x} | bytes={bytes_read} | source=OPAQUE_RAW_BYTES"),
            );
            0
        }
        Err(error) => {
            write_message(message_out, message_capacity, &format!("RPF9 range read failed: {error}"));
            2
        }
    }
}


#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IXRRpf9SignatureCandidate {
    pub offset: u64,
    /// 1 = nested RPF9 magic candidate; 2 = zlib CMF/FLG header candidate.
    pub kind: u32,
}

/// Scans a bounded portion of an opened RPF9 archive and returns heuristic
/// signature candidates. Caller-owned output storage is used throughout.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_scan_rpf9_signatures(
    handle: *mut IXRRuntimeHandle,
    archive_index: u32,
    max_scan_bytes: u64,
    chunk_size: usize,
    candidates_out: *mut IXRRpf9SignatureCandidate,
    candidate_capacity: usize,
    candidate_count_out: *mut usize,
    bytes_scanned_out: *mut u64,
    truncated_out: *mut u8,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    const MAX_SCAN_BYTES: u64 = 256 * 1024 * 1024;
    const MAX_READ_BYTES: usize = 1024 * 1024;
    const MAX_CANDIDATES: usize = 4096;

    if handle.is_null()
        || candidate_count_out.is_null()
        || bytes_scanned_out.is_null()
        || truncated_out.is_null()
        || (candidate_capacity > 0 && candidates_out.is_null())
    {
        write_message(message_out, message_capacity, "RPF9 scan: required handle/output pointer is null");
        return 3;
    }
    if max_scan_bytes > MAX_SCAN_BYTES
        || chunk_size > MAX_READ_BYTES - 3
        || candidate_capacity > MAX_CANDIDATES
    {
        write_message(
            message_out,
            message_capacity,
            "RPF9 scan: limits exceeded (scan<=256 MiB, chunk<=1 MiB-3, candidates<=4096)",
        );
        return 2;
    }

    unsafe {
        *candidate_count_out = 0;
        *bytes_scanned_out = 0;
        *truncated_out = 0;
    }

    let controller = unsafe { &mut *handle };
    let Some(regions) = controller.runtime.rpf9_archive_regions(archive_index as usize) else {
        write_message(message_out, message_capacity, "RPF9 scan: archive index does not exist");
        return 2;
    };

    let options = ixr_loader::rpf9_scan::Rpf9SignatureScanOptions {
        max_scan_bytes,
        chunk_size,
        max_candidates: candidate_capacity,
    };
    let report = ixr_loader::rpf9_scan::scan_rpf9_signature_ranges(
        regions.file_size,
        options,
        |offset, output| {
            controller.runtime
                .read_rpf9_opaque_range(archive_index as usize, offset, output)
                .map_err(|error| error.to_string())
        },
    );

    match report {
        Ok(report) => {
            for (index, candidate) in report.candidates.iter().enumerate() {
                let kind = match candidate.kind {
                    ixr_loader::rpf9_scan::Rpf9SignatureKind::NestedRpf9Magic => 1,
                    ixr_loader::rpf9_scan::Rpf9SignatureKind::ZlibHeaderCandidate => 2,
                };
                unsafe {
                    candidates_out.add(index).write(IXRRpf9SignatureCandidate {
                        offset: candidate.offset,
                        kind,
                    });
                }
            }
            unsafe {
                *candidate_count_out = report.candidates.len();
                *bytes_scanned_out = report.bytes_scanned;
                *truncated_out = u8::from(report.truncated);
            }
            write_message(
                message_out,
                message_capacity,
                &format!(
                    "RPF9 SIGNATURE SCAN PASS | bytes_scanned={} | candidates={} | truncated={} | RPF9=marker_only | zlib=header_heuristic",
                    report.bytes_scanned,
                    report.candidates.len(),
                    report.truncated,
                ),
            );
            0
        }
        Err(error) => {
            write_message(message_out, message_capacity, &format!("RPF9 signature scan failed: {error}"));
            2
        }
    }
}

/// Executes a bounded x86-64 guest validation program from an opened IXRP v1 resource.
/// This is the existing Rust interpreter path exposed to iOS; it is not a Windows
/// process loader and does not execute native ARM64 or unrestricted guest code.
/// max_steps must be in 1..=1,000,000. Output pointers must each reference writable storage.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_execute_x86_64_resource(
    handle: *mut IXRRuntimeHandle,
    package_index: u32,
    resource_id: u64,
    max_steps: usize,
    rax_out: *mut u64,
    instruction_pointer_out: *mut u64,
    program_bytes_out: *mut usize,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null()
        || rax_out.is_null()
        || instruction_pointer_out.is_null()
        || program_bytes_out.is_null()
    {
        write_message(
            message_out,
            message_capacity,
            "x86-64 execution requires a Runtime handle and all result output pointers",
        );
        return 2;
    }
    if max_steps == 0 || max_steps > 1_000_000 {
        write_message(
            message_out,
            message_capacity,
            "x86-64 instruction limit must be in 1..=1000000",
        );
        return 2;
    }

    let controller = unsafe { &mut *handle };
    match controller.runtime.execute_x86_64_resource(
        package_index as usize,
        ixr_resource::ResourceId(resource_id),
        max_steps,
    ) {
        Ok(result) => {
            unsafe {
                ptr::write(rax_out, result.rax);
                ptr::write(instruction_pointer_out, result.final_instruction_pointer);
                ptr::write(program_bytes_out, result.program_bytes);
            }
            write_message(
                message_out,
                message_capacity,
                &format!(
                    "X86_64 INTERPRETER PASS | resource={} | program_bytes={} | final_rip={} | rax={} | max_steps={} | execution=native-Rust-interpreter",
                    resource_id,
                    result.program_bytes,
                    result.final_instruction_pointer,
                    result.rax,
                    max_steps
                ),
            );
            0
        }
        Err(error) => {
            write_message(
                message_out,
                message_capacity,
                &format!("x86-64 guest execution failed: {error}"),
            );
            2
        }
    }
}

/// Runs the deterministic multi-workload CPU feasibility benchmark through the
/// same Rust benchmark library used by the CLI example.
/// sample_seconds must be in 1..=10. The call is synchronous; iOS callers should
/// invoke it from a background queue. The Runtime must already be RUNNING.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_cpu_benchmark(
    handle: *mut IXRRuntimeHandle,
    sample_seconds: u32,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() {
        write_message(message_out, message_capacity, "CPU benchmark requires a Runtime handle");
        return 2;
    }
    if message_out.is_null() || message_capacity == 0 {
        return 2;
    }
    if !(1..=10).contains(&sample_seconds) {
        write_message(message_out, message_capacity, "CPU benchmark sample_seconds must be in 1..=10");
        return 2;
    }

    let controller = unsafe { &mut *handle };
    if controller.runtime.status().state != ixr_core::RuntimeState::Running {
        write_message(message_out, message_capacity, "CPU benchmark requires Runtime state RUNNING");
        return 2;
    }

    // Do not allow a Rust panic to unwind across the Swift/C ABI boundary.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ixr_cpu::benchmark::run_feasibility_benchmark(u64::from(sample_seconds))
    }));

    match result {
        Ok(Ok(report)) => {
            write_message(message_out, message_capacity, &report);
            0
        }
        Ok(Err(error)) => {
            write_message(message_out, message_capacity, &format!("CPU BENCHMARK FAIL: {error}"));
            2
        }
        Err(_) => {
            write_message(message_out, message_capacity, "CPU BENCHMARK FAIL: internal panic was caught");
            2
        }
    }
}

/// Opens a file-backed IXRP v2 package through the persistent Runtime.
/// The v2 package embeds per-resource IXCT chunk tables in its package data.
/// Executes a caller-supplied AMD64 PE32+ image through the Runtime's
/// mapped guest address space and bounded x86-64 interpreter.
/// The caller must provide a readable image buffer; all result pointers must
/// reference writable storage. Imports are not resolved.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_execute_pe32_plus_image(
    handle: *mut IXRRuntimeHandle,
    image: *const u8,
    image_len: usize,
    max_steps: usize,
    entry_point_out: *mut u64,
    final_instruction_pointer_out: *mut u64,
    rax_out: *mut u64,
    executable_bytes_out: *mut usize,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null()
        || image.is_null()
        || entry_point_out.is_null()
        || final_instruction_pointer_out.is_null()
        || rax_out.is_null()
        || executable_bytes_out.is_null()
        || image_len == 0
    {
        write_message(
            message_out,
            message_capacity,
            "PE32+ execution requires a Runtime handle, non-empty image and all result output pointers",
        );
        return 2;
    }
    if max_steps == 0 || max_steps > 1_000_000 {
        write_message(
            message_out,
            message_capacity,
            "PE32+ instruction limit must be in 1..=1000000",
        );
        return 2;
    }

    // SAFETY: the C ABI caller guarantees image points to image_len readable bytes.
    let image_bytes = unsafe { slice::from_raw_parts(image, image_len) };
    let controller = unsafe { &mut *handle };
    match controller.runtime.load_and_execute_pe32_plus(image_bytes, max_steps) {
        Ok(result) => {
            unsafe {
                ptr::write(entry_point_out, result.entry_point);
                ptr::write(final_instruction_pointer_out, result.final_instruction_pointer);
                ptr::write(rax_out, result.rax);
                ptr::write(executable_bytes_out, result.executable_bytes);
            }
            write_message(
                message_out,
                message_capacity,
                &format!(
                    "PE32+ ENTRY EXECUTION PASS | image_base={:#x} | mapped_base={:#x} | entry_point={:#x} | executable_bytes={} | final_rip={:#x} | rax={} | import_modules={} | imports=NOT_RESOLVED | max_steps={} | execution=native-Rust-interpreter | GTA_VI=NO",
                    result.load.image_base,
                    result.load.mapped_base,
                    result.entry_point,
                    result.executable_bytes,
                    result.final_instruction_pointer,
                    result.rax,
                    result.load.import_module_count,
                    max_steps
                ),
            );
            0
        }
        Err(error) => {
            write_message(
                message_out,
                message_capacity,
                &format!("PE32+ guest entry-point execution failed: {error}"),
            );
            2
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_open_package_v2(
    handle: *mut IXRRuntimeHandle,
    path: *const c_char,
    package_index_out: *mut u32,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() || path.is_null() || package_index_out.is_null() {
        write_message(message_out, message_capacity, "Runtime handle, v2 package path, and package index output are required");
        return 2;
    }
    let path = match unsafe { CStr::from_ptr(path) }.to_str() {
        Ok(path) => path,
        Err(_) => {
            write_message(message_out, message_capacity, "Package path is not valid UTF-8");
            return 2;
        }
    };

    let controller = unsafe { &mut *handle };
    match controller.runtime.open_package_v2(path) {
        Ok(index) => {
            let Ok(index_u32) = u32::try_from(index) else {
                write_message(message_out, message_capacity, "Package index exceeds C ABI range");
                return 2;
            };
            unsafe { *package_index_out = index_u32; }
            write_message(
                message_out,
                message_capacity,
                &format!(
                    "IXRP V2 PACKAGE OPENED | index={} | packages={}",
                    index,
                    controller.runtime.package_v2_count()
                ),
            );
            0
        }
        Err(error) => {
            write_message(message_out, message_capacity, &format!("IXRP v2 package open failed: {error}"));
            2
        }
    }
}

/// Reads a decoded range from an IXRP v2 package. The Runtime seeks only the
/// chunks intersecting the requested range and decodes into a bounded workspace.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_read_decoded_range_v2(
    handle: *mut IXRRuntimeHandle,
    package_index: u32,
    resource_id: u64,
    decoded_offset: u64,
    output_buffer: *mut u8,
    output_capacity: usize,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() {
        write_message(message_out, message_capacity, "Runtime handle is null");
        return 2;
    }
    let output: &mut [u8] = if output_capacity == 0 {
        &mut []
    } else {
        if output_buffer.is_null() {
            write_message(message_out, message_capacity, "Output buffer is null");
            return 2;
        }
        unsafe { slice::from_raw_parts_mut(output_buffer, output_capacity) }
    };

    let controller = unsafe { &mut *handle };
    let result = match controller.runtime.read_decoded_resource_range_v2(
        package_index as usize,
        ixr_resource::ResourceId(resource_id),
        decoded_offset,
        output,
    ) {
        Ok(result) => result,
        Err(error) => {
            write_message(message_out, message_capacity, &format!("IXRP v2 decoded range read failed: {error}"));
            return 2;
        }
    };

    let budget_bytes = controller.runtime.memory_budget()
        .map_or(0, |budget| budget.used_bytes());
    write_message(
        message_out,
        message_capacity,
        &format!(
            "IXRP V2 DECODE PASS | package={} | resource={} | bytes_written={} | chunks_decoded={} | cache_hits={} | chunks_used={} | cache_insertions={} | runtime_budget_used={}",
            package_index,
            resource_id,
            result.bytes_written,
            result.chunks_decoded,
            result.cache_hits,
            result.chunks_decoded + result.cache_hits,
            result.cache_insertions,
            budget_bytes
        ),
    );
    0
}

/// Reads a raw file-backed resource range through the Runtime's package-scoped cache.
/// output_buffer must address output_capacity writable bytes when output_capacity > 0.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_read_resource_range(
    handle: *mut IXRRuntimeHandle,
    package_index: u32,
    resource_id: u64,
    relative_offset: u64,
    output_buffer: *mut u8,
    output_capacity: usize,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() {
        write_message(message_out, message_capacity, "Runtime handle is null");
        return 2;
    }
    let output: &mut [u8] = if output_capacity == 0 {
        &mut []
    } else {
        if output_buffer.is_null() {
            write_message(message_out, message_capacity, "Output buffer is null");
            return 2;
        }
        unsafe { slice::from_raw_parts_mut(output_buffer, output_capacity) }
    };

    let controller = unsafe { &mut *handle };
    let result = match controller.runtime.read_resource_range(
        package_index as usize,
        ixr_resource::ResourceId(resource_id),
        relative_offset,
        output,
    ) {
        Ok(result) => result,
        Err(error) => {
            write_message(message_out, message_capacity, &format!("Resource range read failed: {error}"));
            return 2;
        }
    };

    let cache_bytes = controller.runtime.resource_cache().map_or(0, |cache| cache.used_bytes());
    let cache_entries = controller.runtime.resource_cache().map_or(0, |cache| cache.entry_count());
    let budget_bytes = controller.runtime.memory_budget().map_or(0, |budget| budget.used_bytes());
    write_message(
        message_out,
        message_capacity,
        &format!(
            "RESOURCE READ PASS | package={} | resource={} | bytes_read={} | cache_hit={} | cache_inserted={} | cache_bytes={} | cache_entries={} | runtime_budget_used={}",
            package_index,
            resource_id,
            result.bytes_read,
            result.cache_hit,
            result.cache_inserted,
            cache_bytes,
            cache_entries,
            budget_bytes
        ),
    );
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_destroy(handle: *mut IXRRuntimeHandle) {
    if handle.is_null() { return; }
    unsafe { drop(Box::from_raw(handle)); }
}

/// Runs the Metal triangle diagnostic through the persistent Runtime-owned
/// graphics device, charging the render target to the same shared memory budget.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_metal_diagnostic(
    handle: *mut IXRRuntimeHandle,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() {
        write_message(message_out, message_capacity, "Runtime handle is null");
        return 2;
    }
    let controller = unsafe { &mut *handle };

    #[cfg(target_os = "ios")]
    {
        let Some(graphics) = controller.graphics.as_ref() else {
            write_message(message_out, message_capacity, "Metal backend is not attached; start Runtime first");
            return 1;
        };
        let budget = graphics.budget();
        let used_before = budget.used_bytes();
        match graphics.backend().validate_test_triangle_with_budget(64, 64, budget) {
            Ok(validation) => {
                let message = format!(
                    "Rust Metal PASS | device={} | size={}x{} | clear={:?} | center={:?} | shared_budget={} | used_before={} | peak={} | used_after={}",
                    graphics.backend().name(), validation.width, validation.height,
                    validation.clear_pixel_bgra8, validation.center_pixel_bgra8,
                    budget.limit_bytes(), used_before, budget.peak_bytes(), budget.used_bytes()
                );
                write_message(message_out, message_capacity, &message);
                0
            }
            Err(error) => {
                write_message(message_out, message_capacity, &error.to_string());
                2
            }
        }
    }

    #[cfg(not(target_os = "ios"))]
    {
        write_message(message_out, message_capacity, "Runtime-owned Metal diagnostic is iOS-only");
        3
    }
}

const MAX_GPU_PROBE_RESOURCE_SETS: usize = 8;

/// Allocates one retained GPU texture/buffer pair.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_gpu_resources_allocate(
    handle: *mut IXRRuntimeHandle,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    ixr_runtime_gpu_resources_allocate_batch(handle, 1, message_out, message_capacity)
}

/// Allocates a bounded batch of retained Metal texture/buffer pairs.
/// Each set owns a 256x256 RGBA8 texture and a 64 KiB storage buffer.
/// All new reservations are transactional: if any allocation fails, every
/// resource created by this call is dropped and the existing retained sets stay intact.
/// The total number of retained sets is capped at 8 to keep this diagnostic bounded.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_gpu_resources_allocate_batch(
    handle: *mut IXRRuntimeHandle,
    set_count: u32,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() {
        write_message(message_out, message_capacity, "Runtime handle is null");
        return 2;
    }
    let requested = set_count as usize;
    if requested == 0 || requested > MAX_GPU_PROBE_RESOURCE_SETS {
        write_message(
            message_out,
            message_capacity,
            "GPU resource batch count must be between 1 and 8",
        );
        return 2;
    }
    let controller = unsafe { &mut *handle };

    #[cfg(target_os = "ios")]
    {
        let Some(graphics) = controller.graphics.as_ref() else {
            write_message(message_out, message_capacity, "Metal backend is not attached; start Runtime first");
            return 1;
        };
        let retained_before = controller.gpu_probe_resources.len();
        if retained_before.checked_add(requested).is_none_or(|total| total > MAX_GPU_PROBE_RESOURCE_SETS) {
            write_message(
                message_out,
                message_capacity,
                &format!(
                    "GPU resource set limit reached | retained={} | requested={} | maximum={}",
                    retained_before, requested, MAX_GPU_PROBE_RESOURCE_SETS
                ),
            );
            return 2;
        }

        let (mut new_resources, used_before, used_after, peak, limit, payload_bytes) = {
            let budget = graphics.budget();
            let used_before = budget.used_bytes();
            let mut resources = Vec::new();
            if resources.try_reserve_exact(requested).is_err() {
                write_message(message_out, message_capacity, "Could not reserve host storage for GPU resource batch");
                return 2;
            }

            for index in 0..requested {
                let texture = match graphics.create_texture(TextureDescriptor {
                    width: 256,
                    height: 256,
                    mip_levels: 1,
                    array_length: 1,
                    format: TextureFormat::Rgba8Unorm,
                    usage: TextureUsage::Sampled,
                }) {
                    Ok(resource) => resource,
                    Err(error) => {
                        write_message(
                            message_out,
                            message_capacity,
                            &format!(
                                "GPU batch allocation rolled back at set {} texture: {}",
                                index + 1,
                                error
                            ),
                        );
                        return 2;
                    }
                };
                let buffer = match graphics.create_buffer(BufferDescriptor {
                    length: 64 * 1024,
                    usage: BufferUsage::Storage,
                }) {
                    Ok(resource) => resource,
                    Err(error) => {
                        // The current texture and all earlier sets are dropped on return.
                        write_message(
                            message_out,
                            message_capacity,
                            &format!(
                                "GPU batch allocation rolled back at set {} buffer: {}",
                                index + 1,
                                error
                            ),
                        );
                        return 2;
                    }
                };
                resources.push(RuntimeGpuProbeResources { texture, buffer });
            }

            let payload_bytes = resources
                .iter()
                .map(|set| set.texture.size_bytes() + set.buffer.size_bytes())
                .sum::<usize>();
            (
                resources,
                used_before,
                budget.used_bytes(),
                budget.peak_bytes(),
                budget.limit_bytes(),
                payload_bytes,
            )
        };

        let added_sets = new_resources.len();
        controller.gpu_probe_resources.append(&mut new_resources);
        write_message(
            message_out,
            message_capacity,
            &format!(
                "GPU resource batch RETAINED | added_sets={} | retained_sets={} | texture_each=262144 bytes | buffer_each=65536 bytes | payload_added={} | budget_limit={} | used_before={} | used_after={} | peak={} | driver_private_overhead=not_measured",
                added_sets,
                controller.gpu_probe_resources.len(),
                payload_bytes,
                limit,
                used_before,
                used_after,
                peak
            ),
        );
        0
    }

    #[cfg(not(target_os = "ios"))]
    {
        let _ = controller;
        write_message(message_out, message_capacity, "Persistent Metal GPU resources are iOS-only");
        3
    }
}

/// Streams a raw BGRA8 resource range from an opened IXRP package into a
/// budgeted Metal texture, then reads it back and verifies byte-for-byte equality.
/// Dimensions are intentionally capped for this diagnostic path.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_stream_resource_to_metal(
    handle: *mut IXRRuntimeHandle,
    package_index: u32,
    resource_id: u64,
    width: u32,
    height: u32,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() {
        write_message(message_out, message_capacity, "Runtime handle is null");
        return 2;
    }
    if width == 0 || height == 0 || width > 512 || height > 512 {
        write_message(message_out, message_capacity, "Streaming probe dimensions must be 1..512");
        return 2;
    }
    let byte_count = match (width as usize).checked_mul(height as usize).and_then(|px| px.checked_mul(4)) {
        Some(bytes) if bytes <= 1024 * 1024 => bytes,
        _ => {
            write_message(message_out, message_capacity, "Streaming probe payload exceeds 1 MiB");
            return 2;
        }
    };
    let staging_bytes = match byte_count.checked_mul(2) {
        Some(bytes) => bytes,
        None => {
            write_message(message_out, message_capacity, "CPU staging byte count overflowed");
            return 2;
        }
    };
    let controller = unsafe { &mut *handle };
    #[cfg(target_os = "ios")]
    {
        let Some(graphics) = controller.graphics.as_ref() else {
            write_message(message_out, message_capacity, "Metal backend is not attached; start Runtime first");
            return 1;
        };
        let Some(shared_budget) = controller.runtime.memory_budget().cloned() else {
            write_message(message_out, message_capacity, "Runtime shared memory budget is unavailable");
            return 2;
        };
        let budget_before_staging = shared_budget.used_bytes();
        let staging_reservation = match shared_budget.try_reserve(staging_bytes) {
            Ok(reservation) => reservation,
            Err(error) => {
                write_message(
                    message_out,
                    message_capacity,
                    &format!("CPU staging buffers exceed Runtime memory budget: {error}"),
                );
                return 2;
            }
        };

        // Both input and readback buffers are caller-owned and accounted before allocation.
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(byte_count).is_err() {
            write_message(message_out, message_capacity, "Could not allocate bounded CPU upload buffer");
            return 2;
        }
        pixels.resize(byte_count, 0);
        let mut readback_pixels = Vec::new();
        if readback_pixels.try_reserve_exact(byte_count).is_err() {
            write_message(message_out, message_capacity, "Could not allocate bounded CPU readback buffer");
            return 2;
        }
        readback_pixels.resize(byte_count, 0);

        let read = match controller.runtime.read_resource_range(
            package_index as usize,
            ixr_resource::ResourceId(resource_id),
            0,
            &mut pixels,
        ) {
            Ok(read) => read,
            Err(error) => {
                write_message(message_out, message_capacity, &format!("File-backed resource read failed: {error}"));
                return 2;
            }
        };
        let texture = match graphics.create_texture(TextureDescriptor {
            width,
            height,
            mip_levels: 1,
            array_length: 1,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsage::Sampled,
        }) {
            Ok(texture) => texture,
            Err(error) => {
                write_message(message_out, message_capacity, &format!("Budgeted Metal texture allocation failed: {error}"));
                return 2;
            }
        };
        if let Err(error) = texture.resource().upload_bgra8_pixels(&pixels) {
            write_message(message_out, message_capacity, &format!("Metal upload failed: {error}"));
            return 2;
        }
        if let Err(error) = texture.resource().read_bgra8_pixels_into(&mut readback_pixels) {
            write_message(message_out, message_capacity, &format!("Metal texture readback failed: {error}"));
            return 2;
        }
        let exact_match = readback_pixels == pixels;
        let cache_bytes = controller.runtime.resource_cache().map_or(0, |cache| cache.used_bytes());
        let cache_entries = controller.runtime.resource_cache().map_or(0, |cache| cache.entry_count());
        let shared_budget_during = shared_budget.used_bytes();
        let texture_bytes = texture.size_bytes();

        drop(texture);
        drop(readback_pixels);
        drop(pixels);
        drop(staging_reservation);
        let shared_budget_after_drop = shared_budget.used_bytes();

        if !exact_match {
            write_message(message_out, message_capacity, "STREAM→METAL FAIL | uploaded/readback bytes differ");
            return 2;
        }
        write_message(
            message_out,
            message_capacity,
            &format!(
                "STREAM→METAL PASS | package={} | resource={} | bytes={} | cache_hit={} | cache_inserted={} | texture={}x{} | texture_bytes={} | cpu_staging_reserved={} | cache_bytes={} | cache_entries={} | shared_budget_before={} | shared_budget_during={} | shared_budget_after_drop={}",
                package_index,
                resource_id,
                read.bytes_read,
                read.cache_hit,
                read.cache_inserted,
                width,
                height,
                texture_bytes,
                staging_bytes,
                cache_bytes,
                cache_entries,
                budget_before_staging,
                shared_budget_during,
                shared_budget_after_drop
            ),
        );
        0
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = controller;
        write_message(message_out, message_capacity, "Streaming to Metal is iOS-only");
        3
    }
}


/// Decodes a BGRA8 range from an IXRP v2 resource, uploads it to a budgeted
/// Metal texture, then reads it back and verifies byte-for-byte equality.
/// This diagnostic deliberately uses bounded CPU staging; it is not zero-copy.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_stream_decoded_range_v2_to_metal(
    handle: *mut IXRRuntimeHandle,
    package_index: u32,
    resource_id: u64,
    decoded_offset: u64,
    width: u32,
    height: u32,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() {
        write_message(message_out, message_capacity, "Runtime handle is null");
        return 2;
    }
    if width == 0 || height == 0 || width > 512 || height > 512 {
        write_message(message_out, message_capacity, "V2 Metal dimensions must be 1..512");
        return 2;
    }
    let byte_count = match (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    {
        Some(bytes) if bytes <= 1024 * 1024 => bytes,
        _ => {
            write_message(message_out, message_capacity, "V2 Metal payload exceeds 1 MiB");
            return 2;
        }
    };
    let staging_bytes = match byte_count.checked_mul(2) {
        Some(bytes) => bytes,
        None => {
            write_message(message_out, message_capacity, "V2 CPU staging byte count overflowed");
            return 2;
        }
    };

    let controller = unsafe { &mut *handle };
    #[cfg(target_os = "ios")]
    {
        let Some(graphics) = controller.graphics.as_ref() else {
            write_message(message_out, message_capacity, "Metal backend is not attached; start Runtime first");
            return 1;
        };
        let Some(shared_budget) = controller.runtime.memory_budget().cloned() else {
            write_message(message_out, message_capacity, "Runtime shared memory budget is unavailable");
            return 2;
        };
        let budget_before_staging = shared_budget.used_bytes();
        let staging_reservation = match shared_budget.try_reserve(staging_bytes) {
            Ok(reservation) => reservation,
            Err(error) => {
                write_message(
                    message_out,
                    message_capacity,
                    &format!("V2 CPU staging buffers exceed Runtime memory budget: {error}"),
                );
                return 2;
            }
        };

        // Reserve both upload and readback buffers against the shared budget
        // before allocating either one.
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(byte_count).is_err() {
            write_message(message_out, message_capacity, "Could not allocate V2 CPU upload buffer");
            return 2;
        }
        pixels.resize(byte_count, 0);
        let mut readback_pixels = Vec::new();
        if readback_pixels.try_reserve_exact(byte_count).is_err() {
            write_message(message_out, message_capacity, "Could not allocate V2 CPU readback buffer");
            return 2;
        }
        readback_pixels.resize(byte_count, 0);

        let decoded = match controller.runtime.read_decoded_resource_range_v2(
            package_index as usize,
            ixr_resource::ResourceId(resource_id),
            decoded_offset,
            &mut pixels,
        ) {
            Ok(decoded) => decoded,
            Err(error) => {
                write_message(message_out, message_capacity, &format!("IXRP v2 decoded range read failed: {error}"));
                return 2;
            }
        };
        if decoded.bytes_written != byte_count {
            write_message(
                message_out,
                message_capacity,
                &format!(
                    "IXRP v2 decoded byte count mismatch | expected={} | actual={}",
                    byte_count, decoded.bytes_written
                ),
            );
            return 2;
        }

        let texture = match graphics.create_texture(TextureDescriptor {
            width,
            height,
            mip_levels: 1,
            array_length: 1,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsage::Sampled,
        }) {
            Ok(texture) => texture,
            Err(error) => {
                write_message(message_out, message_capacity, &format!("Budgeted Metal texture allocation failed: {error}"));
                return 2;
            }
        };
        if let Err(error) = texture.resource().upload_bgra8_pixels(&pixels) {
            write_message(message_out, message_capacity, &format!("V2 Metal upload failed: {error}"));
            return 2;
        }
        if let Err(error) = texture.resource().read_bgra8_pixels_into(&mut readback_pixels) {
            write_message(message_out, message_capacity, &format!("V2 Metal texture readback failed: {error}"));
            return 2;
        }

        let exact_match = readback_pixels == pixels;
        let texture_bytes = texture.size_bytes();
        let shared_budget_during = shared_budget.used_bytes();
        drop(texture);
        drop(readback_pixels);
        drop(pixels);
        drop(staging_reservation);
        let shared_budget_after_drop = shared_budget.used_bytes();

        if !exact_match {
            write_message(message_out, message_capacity, "IXRP V2→METAL FAIL | uploaded/readback bytes differ");
            return 2;
        }
        write_message(
            message_out,
            message_capacity,
            &format!(
                "IXRP V2→METAL PASS | package={} | resource={} | decoded_offset={} | decoded_bytes={} | chunks_decoded={} | cache_hits={} | chunks_used={} | cache_insertions={} | bytes_match=true | texture={}x{} | texture_bytes={} | cpu_staging_reserved={} | shared_budget_before={} | shared_budget_during={} | shared_budget_after_drop={}",
                package_index,
                resource_id,
                decoded_offset,
                decoded.bytes_written,
                decoded.chunks_decoded,
                decoded.cache_hits,
                decoded.chunks_decoded + decoded.cache_hits,
                decoded.cache_insertions,
                width,
                height,
                texture_bytes,
                staging_bytes,
                budget_before_staging,
                shared_budget_during,
                shared_budget_after_drop
            ),
        );
        0
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = controller;
        write_message(message_out, message_capacity, "IXRP v2 streaming to Metal is iOS-only");
        3
    }
}

/// Releases the retained Metal probe resources and returns their reservations
/// to the Runtime-wide memory budget. Call from a background thread.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_runtime_gpu_resources_release(
    handle: *mut IXRRuntimeHandle,
    message_out: *mut c_char,
    message_capacity: usize,
) -> i32 {
    if handle.is_null() {
        write_message(message_out, message_capacity, "Runtime handle is null");
        return 2;
    }
    let controller = unsafe { &mut *handle };

    #[cfg(target_os = "ios")]
    {
        let released_sets = std::mem::take(&mut controller.gpu_probe_resources);
        let released_count = released_sets.len();
        let released_bytes = released_sets
            .iter()
            .map(|resources| resources.texture.size_bytes() + resources.buffer.size_bytes())
            .sum::<usize>();
        drop(released_sets);
        let budget = controller.graphics.as_ref().map(|graphics| graphics.budget());
        let used_after = budget.map(|value| value.used_bytes()).unwrap_or(0);
        let peak = budget.map(|value| value.peak_bytes()).unwrap_or(0);
        write_message(
            message_out,
            message_capacity,
            &format!(
                "GPU resources RELEASED | released_sets={} | payload_released={} | budget_used_after={} | peak={}",
                released_count, released_bytes, used_after, peak
            ),
        );
        0
    }

    #[cfg(not(target_os = "ios"))]
    {
        let _ = controller;
        write_message(message_out, message_capacity, "Persistent Metal GPU resources are iOS-only");
        3
    }
}

#[cfg(all(test, not(target_os = "ios")))]
mod persistent_runtime_tests {
    use super::*;

    #[test]
    fn persistent_handle_bootstraps_reports_platform_limit_and_stops_cleanly() {
        let handle = ixr_runtime_create();
        assert!(!handle.is_null());

        let mut start_buffer = [0_i8; 256];
        let start_status = ixr_runtime_start(handle, start_buffer.as_mut_ptr(), start_buffer.len());
        assert_eq!(start_status, 3);
        let start_message = unsafe { core::ffi::CStr::from_ptr(start_buffer.as_ptr()) }
            .to_str().unwrap();
        assert!(start_message.contains("bootstrap completed"));

        let mut status_buffer = [0_i8; 256];
        assert_eq!(ixr_runtime_status(handle, status_buffer.as_mut_ptr(), status_buffer.len()), 0);
        let status_message = unsafe { core::ffi::CStr::from_ptr(status_buffer.as_ptr()) }
            .to_str().unwrap();
        assert!(status_message.contains("state=Ready"));
        assert!(status_message.contains("memory=true"));

        let mut stop_buffer = [0_i8; 256];
        assert_eq!(ixr_runtime_stop(handle, stop_buffer.as_mut_ptr(), stop_buffer.len()), 0);
        let stop_message = unsafe { core::ffi::CStr::from_ptr(stop_buffer.as_ptr()) }
            .to_str().unwrap();
        assert!(stop_message.contains("STOPPED"));

        ixr_runtime_destroy(handle);
    }

    #[test]
    fn gpu_resource_ffi_is_null_safe_and_platform_gated_on_host() {
        let mut buffer = [0_i8; 128];
        assert_eq!(
            ixr_runtime_gpu_resources_allocate(ptr::null_mut(), buffer.as_mut_ptr(), buffer.len()),
            2
        );
        assert_eq!(
            ixr_runtime_gpu_resources_release(ptr::null_mut(), buffer.as_mut_ptr(), buffer.len()),
            2
        );

        let handle = ixr_runtime_create();
        assert!(!handle.is_null());
        let allocate_status = ixr_runtime_gpu_resources_allocate(handle, buffer.as_mut_ptr(), buffer.len());
        assert_eq!(allocate_status, 3);
        let allocate_message = unsafe { core::ffi::CStr::from_ptr(buffer.as_ptr()) }
            .to_str().unwrap();
        assert!(allocate_message.contains("iOS-only"));

        let release_status = ixr_runtime_gpu_resources_release(handle, buffer.as_mut_ptr(), buffer.len());
        assert_eq!(release_status, 3);
        let release_message = unsafe { core::ffi::CStr::from_ptr(buffer.as_ptr()) }
            .to_str().unwrap();
        assert!(release_message.contains("iOS-only"));
        ixr_runtime_destroy(handle);
    }

    #[test]
    fn persistent_runtime_file_range_api_reports_cache_miss_then_hit() {
        use std::ffi::CString;
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ixr-ffi-resource-cache-{}-{}.ixrp",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));
        let payload = b"data";
        let payload_offset = 16 + 24;
        let mut package = vec![0u8; payload_offset + payload.len()];
        package[0..4].copy_from_slice(b"IXRP");
        package[4..6].copy_from_slice(&1u16.to_le_bytes());
        package[8..12].copy_from_slice(&1u32.to_le_bytes());
        package[12..16].copy_from_slice(&16u32.to_le_bytes());
        package[16..24].copy_from_slice(&7u64.to_le_bytes());
        package[24..32].copy_from_slice(&(payload_offset as u64).to_le_bytes());
        package[32..40].copy_from_slice(&(payload.len() as u64).to_le_bytes());
        package[payload_offset..].copy_from_slice(payload);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(&package).unwrap();
        drop(file);

        let handle = ixr_runtime_create();
        let mut start_message = [0_i8; 256];
        let start_status = ixr_runtime_start(handle, start_message.as_mut_ptr(), start_message.len());
        assert_eq!(start_status, 3, "host starts Runtime bootstrap but has no iOS Metal device");

        let path_c = CString::new(path.to_str().unwrap()).unwrap();
        let mut package_index = u32::MAX;
        let mut message = [0_i8; 512];
        let open_status = ixr_runtime_open_package(
            handle,
            path_c.as_ptr(),
            &mut package_index,
            message.as_mut_ptr(),
            message.len(),
        );
        assert_eq!(open_status, 0);
        assert_eq!(package_index, 0);

        let mut output = [0u8; 4];
        let first_status = ixr_runtime_read_resource_range(
            handle, package_index, 7, 0, output.as_mut_ptr(), output.len(),
            message.as_mut_ptr(), message.len(),
        );
        assert_eq!(first_status, 0);
        assert_eq!(&output, b"data");
        let first_message = unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap();
        assert!(first_message.contains("cache_hit=false"));
        assert!(first_message.contains("cache_inserted=true"));

        output.fill(0);
        let second_status = ixr_runtime_read_resource_range(
            handle, package_index, 7, 0, output.as_mut_ptr(), output.len(),
            message.as_mut_ptr(), message.len(),
        );
        assert_eq!(second_status, 0);
        assert_eq!(&output, b"data");
        let second_message = unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap();
        assert!(second_message.contains("cache_hit=true"));
        assert!(second_message.contains("cache_inserted=false"));

        let mut stop_message = [0_i8; 256];
        assert_eq!(ixr_runtime_stop(handle, stop_message.as_mut_ptr(), stop_message.len()), 0);
        let stop_report = unsafe { CStr::from_ptr(stop_message.as_ptr()) }.to_str().unwrap();
        assert!(stop_report.contains("budget_after_stop=0"));
        ixr_runtime_destroy(handle);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn persistent_runtime_v2_package_api_opens_and_decodes_selected_ranges() {
        use std::ffi::CString;
        use std::io::Cursor;
        use std::sync::atomic::{AtomicU64, Ordering};
        use ixr_resource::package_v2::PackageWriterV2;
        use ixr_resource::packer::PackOptions;

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ixr-ffi-v2-package-{}-{}.ixrp",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));
        let payload = vec![b'Z'; 4096];
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let build_budget = ixr_memory::MemoryBudget::new(1024 * 1024);
        let mut writer = PackageWriterV2::new(file).unwrap();
        writer.add_resource(
            ixr_resource::ResourceId(55),
            &mut Cursor::new(payload.clone()),
            payload.len() as u64,
            PackOptions { chunk_size: 1024, ..PackOptions::default() },
            &build_budget,
        ).unwrap();
        writer.finish().unwrap();

        let handle = ixr_runtime_create();
        let mut bootstrap_message = [0_i8; 256];
        assert_eq!(
            ixr_runtime_start(handle, bootstrap_message.as_mut_ptr(), bootstrap_message.len()),
            3,
            "host bootstraps Runtime but has no iOS Metal device",
        );

        let path_c = CString::new(path.to_str().unwrap()).unwrap();
        let mut package_index = u32::MAX;
        let mut message = [0_i8; 512];
        assert_eq!(
            ixr_runtime_open_package_v2(
                handle, path_c.as_ptr(), &mut package_index,
                message.as_mut_ptr(), message.len(),
            ),
            0,
        );
        assert_eq!(package_index, 0);
        let open_message = unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap();
        assert!(open_message.contains("IXRP V2 PACKAGE OPENED"));

        let mut output = [0u8; 700];
        assert_eq!(
            ixr_runtime_read_decoded_range_v2(
                handle, package_index, 55, 600,
                output.as_mut_ptr(), output.len(),
                message.as_mut_ptr(), message.len(),
            ),
            0,
        );
        assert_eq!(output.as_slice(), &payload[600..1300]);
        let read_message = unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap();
        assert!(read_message.contains("chunks_used=2"));
        assert!(read_message.contains("cache_insertions=2"));

        let mut stop_message = [0_i8; 256];
        assert_eq!(ixr_runtime_stop(handle, stop_message.as_mut_ptr(), stop_message.len()), 0);
        let stop_report = unsafe { CStr::from_ptr(stop_message.as_ptr()) }.to_str().unwrap();
        assert!(stop_report.contains("budget_after_stop=0"));
        ixr_runtime_destroy(handle);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn gpu_resource_batch_rejects_zero_and_oversized_counts() {
        let handle = ixr_runtime_create();
        assert!(!handle.is_null());
        let mut buffer = [0_i8; 128];

        assert_eq!(
            ixr_runtime_gpu_resources_allocate_batch(handle, 0, buffer.as_mut_ptr(), buffer.len()),
            2
        );
        assert_eq!(
            ixr_runtime_gpu_resources_allocate_batch(handle, 9, buffer.as_mut_ptr(), buffer.len()),
            2
        );

        let message = unsafe { core::ffi::CStr::from_ptr(buffer.as_ptr()) }.to_str().unwrap();
        assert!(message.contains("between 1 and 8"));
        ixr_runtime_destroy(handle);
    }

    #[test]
    fn x86_execution_ffi_rejects_null_handles_and_invalid_step_limits() {
        let mut buffer = [0_i8; 160];
        let mut rax = 0_u64;
        let mut rip = 0_u64;
        let mut bytes = 0_usize;
        assert_eq!(
            ixr_runtime_execute_x86_64_resource(
                ptr::null_mut(), 0, 7, 16,
                &mut rax, &mut rip, &mut bytes,
                buffer.as_mut_ptr(), buffer.len(),
            ),
            2,
        );
        assert!(unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_str().unwrap().contains("requires a Runtime handle"));

        let handle = ixr_runtime_create();
        assert_eq!(
            ixr_runtime_execute_x86_64_resource(
                handle, 0, 7, 1_000_001,
                &mut rax, &mut rip, &mut bytes,
                buffer.as_mut_ptr(), buffer.len(),
            ),
            2,
        );
        assert!(unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_str().unwrap().contains("instruction limit"));
        ixr_runtime_destroy(handle);
    }

    #[test]
    fn x86_execution_ffi_runs_a_package_resource_end_to_end() {
        use std::ffi::CString;
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ixr-ffi-x86-execution-{}-{}.ixrp",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));

        // Self-authored x86-64 fixture: mov eax, 42; ret.
        let program: [u8; 6] = [0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3];
        let payload_offset = 16 + 24;
        let mut package = vec![0_u8; payload_offset + program.len()];
        package[0..4].copy_from_slice(b"IXRP");
        package[4..6].copy_from_slice(&1_u16.to_le_bytes());
        package[8..12].copy_from_slice(&1_u32.to_le_bytes());
        package[12..16].copy_from_slice(&16_u32.to_le_bytes());
        package[16..24].copy_from_slice(&7_u64.to_le_bytes());
        package[24..32].copy_from_slice(&(payload_offset as u64).to_le_bytes());
        package[32..40].copy_from_slice(&(program.len() as u64).to_le_bytes());
        package[payload_offset..].copy_from_slice(&program);

        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(&package).unwrap();
        drop(file);

        let handle = ixr_runtime_create();
        assert!(!handle.is_null());
        // The host has no Metal device, so initialise the core Runtime directly
        // and mark the platform-independent lifecycle gate for this interpreter test.
        let controller = unsafe { &mut *handle };
        controller.runtime.bootstrap().unwrap();
        controller.runtime.mark_graphics_ready().unwrap();
        controller.runtime.start().unwrap();

        let path_c = CString::new(path.to_str().unwrap()).unwrap();
        let mut package_index = u32::MAX;
        let mut message = [0_i8; 512];
        assert_eq!(
            ixr_runtime_open_package(
                handle,
                path_c.as_ptr(),
                &mut package_index,
                message.as_mut_ptr(),
                message.len(),
            ),
            0,
        );
        assert_eq!(package_index, 0);

        let mut rax = 0_u64;
        let mut rip = 0_u64;
        let mut bytes = 0_usize;
        assert_eq!(
            ixr_runtime_execute_x86_64_resource(
                handle,
                package_index,
                7,
                16,
                &mut rax,
                &mut rip,
                &mut bytes,
                message.as_mut_ptr(),
                message.len(),
            ),
            0,
        );
        assert_eq!(rax, 42);
        assert_eq!(rip, 0x4000_0000 + program.len() as u64);
        assert_eq!(bytes, program.len());
        let execution_message = unsafe { CStr::from_ptr(message.as_ptr()) }
            .to_str().unwrap();
        assert!(execution_message.contains("X86_64 INTERPRETER PASS"));
        assert!(execution_message.contains("execution=native-Rust-interpreter"));

        let mut stop_message = [0_i8; 256];
        assert_eq!(
            ixr_runtime_stop(handle, stop_message.as_mut_ptr(), stop_message.len()),
            0,
        );
        let stop_report = unsafe { CStr::from_ptr(stop_message.as_ptr()) }
            .to_str().unwrap();
        assert!(stop_report.contains("budget_after_stop=0"));

        ixr_runtime_destroy(handle);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn persistent_runtime_functions_reject_null_handles() {
        let mut buffer = [0_i8; 64];
        assert_eq!(ixr_runtime_start(ptr::null_mut(), buffer.as_mut_ptr(), buffer.len()), 2);
        assert_eq!(ixr_runtime_stop(ptr::null_mut(), buffer.as_mut_ptr(), buffer.len()), 2);
        assert_eq!(ixr_runtime_status(ptr::null(), buffer.as_mut_ptr(), buffer.len()), 2);
        ixr_runtime_destroy(ptr::null_mut());
    }
}
