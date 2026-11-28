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
/// Returns 0 success, 1 Metal unavailable, 2 diagnostic error, 3 non-iOS.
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
        let result = (|| -> Result<String, String> {
            let backend = MetalBackend::new().map_err(|e| e.to_string())?;
            let validation = backend.validate_test_triangle(64, 64).map_err(|e| e.to_string())?;
            Ok(format!("Rust Metal PASS | device={} | size={}x{} | clear={:?} | center={:?}",
                backend.name(), validation.width, validation.height,
                validation.clear_pixel_bgra8, validation.center_pixel_bgra8))
        })();
        match result {
            Ok(msg) => { write_message(message_out, message_capacity, &msg); 0 }
            Err(msg) => { write_message(message_out, message_capacity, &msg); 2 }
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        write_message(message_out, message_capacity, "Rust Metal diagnostic is iOS-only");
        3
    }
}
