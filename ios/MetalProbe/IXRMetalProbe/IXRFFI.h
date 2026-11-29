#ifndef IXR_FFI_H
#define IXR_FFI_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
uint32_t ixr_ffi_abi_version(void);
uint32_t ixr_ffi_ping(void);
int32_t ixr_rpf9_inspect_header(const uint8_t *input, size_t input_len, uint8_t *raw_header_out, size_t raw_header_capacity, char *message_out, size_t message_capacity);
int32_t ixr_rpf9_inspect_regions(uint64_t file_size, uint64_t *header_offset_out, uint64_t *header_length_out, uint64_t *remainder_offset_out, uint64_t *remainder_length_out, char *message_out, size_t message_capacity);
typedef struct IXRRuntimeHandle IXRRuntimeHandle;
int32_t ixr_metal_diagnostic(char *message_out, size_t message_capacity);
int32_t ixr_runtime_metal_diagnostic(IXRRuntimeHandle *handle, char *message_out, size_t message_capacity);
int32_t ixr_runtime_gpu_resources_allocate(IXRRuntimeHandle *handle, char *message_out, size_t message_capacity);
int32_t ixr_runtime_gpu_resources_allocate_batch(IXRRuntimeHandle *handle, uint32_t set_count, char *message_out, size_t message_capacity);
int32_t ixr_runtime_gpu_resources_release(IXRRuntimeHandle *handle, char *message_out, size_t message_capacity);
int32_t ixr_runtime_smoke_test(char *message_out, size_t message_capacity);
IXRRuntimeHandle *ixr_runtime_create(void);
int32_t ixr_runtime_start(IXRRuntimeHandle *handle, char *message_out, size_t message_capacity);
int32_t ixr_runtime_stop(IXRRuntimeHandle *handle, char *message_out, size_t message_capacity);
int32_t ixr_runtime_status(const IXRRuntimeHandle *handle, char *message_out, size_t message_capacity);
int32_t ixr_runtime_hle_register_name(IXRRuntimeHandle *handle, const uint8_t *module_name, size_t module_name_len, const uint8_t *import_name, size_t import_name_len, uint32_t api_id, char *message_out, size_t message_capacity);
int32_t ixr_runtime_hle_register_ordinal(IXRRuntimeHandle *handle, const uint8_t *module_name, size_t module_name_len, uint16_t ordinal, uint32_t api_id, char *message_out, size_t message_capacity);
int32_t ixr_runtime_hle_install_shim(IXRRuntimeHandle *handle, uint32_t api_id, const uint8_t *code, size_t code_len, uint64_t *guest_address_out, char *message_out, size_t message_capacity);
int32_t ixr_runtime_open_package(IXRRuntimeHandle *handle, const char *path, uint32_t *package_index_out, char *message_out, size_t message_capacity);
int32_t ixr_runtime_execute_x86_64_resource(IXRRuntimeHandle *handle, uint32_t package_index, uint64_t resource_id, size_t max_steps, uint64_t *rax_out, uint64_t *instruction_pointer_out, size_t *program_bytes_out, char *message_out, size_t message_capacity);
int32_t ixr_runtime_execute_pe32_plus_image(IXRRuntimeHandle *handle, const uint8_t *image, size_t image_len, size_t max_steps, uint64_t *entry_point_out, uint64_t *final_instruction_pointer_out, uint64_t *rax_out, size_t *executable_bytes_out, char *message_out, size_t message_capacity);
int32_t ixr_runtime_open_package_v2(IXRRuntimeHandle *handle, const char *path, uint32_t *package_index_out, char *message_out, size_t message_capacity);
int32_t ixr_runtime_read_decoded_range_v2(IXRRuntimeHandle *handle, uint32_t package_index, uint64_t resource_id, uint64_t decoded_offset, uint8_t *output_buffer, size_t output_capacity, char *message_out, size_t message_capacity);
int32_t ixr_runtime_read_resource_range(IXRRuntimeHandle *handle, uint32_t package_index, uint64_t resource_id, uint64_t relative_offset, uint8_t *output_buffer, size_t output_capacity, char *message_out, size_t message_capacity);
int32_t ixr_runtime_stream_resource_to_metal(IXRRuntimeHandle *handle, uint32_t package_index, uint64_t resource_id, uint32_t width, uint32_t height, char *message_out, size_t message_capacity);
int32_t ixr_runtime_stream_decoded_range_v2_to_metal(IXRRuntimeHandle *handle, uint32_t package_index, uint64_t resource_id, uint64_t decoded_offset, uint32_t width, uint32_t height, char *message_out, size_t message_capacity);
void ixr_runtime_destroy(IXRRuntimeHandle *handle);
#ifdef __cplusplus
}
#endif
#endif
