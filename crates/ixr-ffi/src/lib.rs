//! Minimal C ABI boundary for the iOS IXR runtime.
//! Diagnostic-only: this does not run game code.

use core::ffi::c_char;
use core::ptr;

#[cfg(target_os = "ios")]
use ixr_graphics::MetalBackend;

#[unsafe(no_mangle)]
pub extern "C" fn ixr_ffi_abi_version() -> u32 { 1 }

#[unsafe(no_mangle)]
pub extern "C" fn ixr_ffi_ping() -> u32 { 0x49585231 }

/// Run Rust-owned Metal validation on iOS. Call from a background thread.
/// Returns 0 success, 1 Metal/device unavailable, 2 diagnostic/render error, 3 non-iOS.
#[unsafe(no_mangle)]
pub extern "C" fn ixr_metal_diagnostic(message_out: *mut c_char, message_capacity: usize) -> i32 {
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

    #[test]
    fn non_ios_diagnostic_reports_platform_status_and_message() {
        let mut buffer = [0_i8; 64];
        let status = ixr_metal_diagnostic(buffer.as_mut_ptr(), buffer.len());
        assert_eq!(status, 3);
        let message = unsafe { core::ffi::CStr::from_ptr(buffer.as_ptr()) };
        assert_eq!(message.to_str().unwrap(), "Rust Metal diagnostic is iOS-only");
    }

    #[test]
    fn diagnostic_handles_null_and_zero_capacity_output_buffers() {
        assert_eq!(ixr_metal_diagnostic(ptr::null_mut(), 0), 3);
        let mut zero_capacity = [0_i8; 1];
        assert_eq!(ixr_metal_diagnostic(zero_capacity.as_mut_ptr(), 0), 3);
        assert_eq!(zero_capacity[0], 0);
    }
}
