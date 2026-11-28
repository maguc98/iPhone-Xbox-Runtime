#ifndef IXR_FFI_H
#define IXR_FFI_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
uint32_t ixr_ffi_abi_version(void);
uint32_t ixr_ffi_ping(void);
int32_t ixr_metal_diagnostic(char *message_out, size_t message_capacity);
int32_t ixr_runtime_smoke_test(char *message_out, size_t message_capacity);
#ifdef __cplusplus
}
#endif
#endif
