import SwiftUI

@main
struct IXRMetalProbeApp: App {
    var body: some Scene { WindowGroup { ProbeView() } }
}

struct ProbeView: View {
    @State private var report = "Runtime 尚未创建。"
    @State private var running = false
    @State private var runtimeStarted = false
    @State private var retainedResourceSets = 0
    @State private var runtimeHandle: OpaquePointer?

    var body: some View {
        VStack(spacing: 16) {
            Text("IXR Runtime")
                .font(.largeTitle.weight(.bold))
            Text("SwiftUI → C ABI → Rust Runtime → Metal")
                .font(.subheadline).foregroundStyle(.secondary)
            HStack(spacing: 8) {
                Circle().fill(runtimeStarted ? .green : .orange).frame(width: 10, height: 10)
                Text(runtimeStarted ? "RUNNING" : "STOPPED")
                    .font(.caption.weight(.bold))
            }
            ScrollView {
                Text(report)
                    .font(.system(.body, design: .monospaced))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding()
                    .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 16))
            }
            VStack(spacing: 10) {
                Button {
                    startPersistentRuntime()
                } label: {
                    Label(running ? "Working…" : "Start Runtime", systemImage: "play.fill")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.borderedProminent)
                .disabled(running || runtimeStarted)

                Button {
                    stopPersistentRuntime()
                } label: {
                    Label("Stop Runtime", systemImage: "stop.fill")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.bordered)
                .disabled(running || !runtimeStarted)

                Button {
                    runMetalDiagnostic()
                } label: {
                    Label("Metal Render Diagnostic", systemImage: "cube.transparent")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.bordered)
                .disabled(running || !runtimeStarted || runtimeHandle == nil)

                Button {
                    runGpuResourceAction(allocate: true, setCount: 1)
                } label: {
                    Label("Allocate 1 GPU Resource Set", systemImage: "memorychip")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.bordered)
                .disabled(running || !runtimeStarted || retainedResourceSets >= 8 || runtimeHandle == nil)

                Button {
                    runGpuResourceAction(allocate: true, setCount: 4)
                } label: {
                    Label("Allocate Batch (×4)", systemImage: "square.stack.3d.up")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.bordered)
                .disabled(running || !runtimeStarted || retainedResourceSets > 4 || runtimeHandle == nil)

                Button {
                    runGpuResourceAction(allocate: false)
                } label: {
                    Label("Release All GPU Resources", systemImage: "arrow.uturn.backward")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.bordered)
                .disabled(running || !runtimeStarted || retainedResourceSets == 0 || runtimeHandle == nil)
            }
        }
        .padding()
    }

    private func startPersistentRuntime() {
        running = true
        report = "Creating persistent Rust Runtime…"
        DispatchQueue.global(qos: .userInitiated).async {
            var buffer = [CChar](repeating: 0, count: 1024)
            guard let handle = ixr_runtime_create() else {
                DispatchQueue.main.async {
                    report = "Runtime creation failed: null handle."
                    running = false
                }
                return
            }
            let status = buffer.withUnsafeMutableBufferPointer { ptr in
                ixr_runtime_start(handle, ptr.baseAddress!, ptr.count)
            }
            let text = String(cString: buffer)
            if status != 0 {
                ixr_runtime_destroy(handle)
            }
            DispatchQueue.main.async {
                runtimeHandle = status == 0 ? handle : nil
                runtimeStarted = status == 0
                report = "Start status: \(status)\n\(text)"
                running = false
            }
        }
    }

    private func stopPersistentRuntime() {
        guard let handle = runtimeHandle else { return }
        running = true
        report = "Stopping Runtime and releasing owned resources…"
        DispatchQueue.global(qos: .userInitiated).async {
            var buffer = [CChar](repeating: 0, count: 1024)
            let status = buffer.withUnsafeMutableBufferPointer { ptr in
                ixr_runtime_stop(handle, ptr.baseAddress!, ptr.count)
            }
            let text = String(cString: buffer)
            ixr_runtime_destroy(handle)
            DispatchQueue.main.async {
                runtimeHandle = nil
                runtimeStarted = false
                retainedResourceSets = 0
                report = "Stop status: \(status)\n\(text)\nRuntime handle destroyed; next start will create a fresh Runtime."
                running = false
            }
        }
    }

    private func runGpuResourceAction(allocate: Bool, setCount: UInt32 = 1) {
        guard let handle = runtimeHandle, runtimeStarted else {
            report = "Start Runtime before managing GPU resources."
            return
        }
        running = true
        report = allocate ? "Allocating \(setCount) retained Metal texture/buffer set(s)…" : "Releasing all retained Metal resources…"
        DispatchQueue.global(qos: .userInitiated).async {
            var buffer = [CChar](repeating: 0, count: 1024)
            let status = buffer.withUnsafeMutableBufferPointer { ptr in
                if allocate {
                    if setCount == 1 {
                        ixr_runtime_gpu_resources_allocate(handle, ptr.baseAddress!, ptr.count)
                    } else {
                        ixr_runtime_gpu_resources_allocate_batch(handle, setCount, ptr.baseAddress!, ptr.count)
                    }
                } else {
                    ixr_runtime_gpu_resources_release(handle, ptr.baseAddress!, ptr.count)
                }
            }
            let text = String(cString: buffer)
            DispatchQueue.main.async {
                if status == 0 {
                    if allocate { retainedResourceSets += Int(setCount) } else { retainedResourceSets = 0 }
                }
                report = "GPU resource status: \(status)\n\(text)"
                running = false
            }
        }
    }

    private func runMetalDiagnostic() {
        guard let handle = runtimeHandle, runtimeStarted else {
            report = "Start Runtime before running the budgeted Metal diagnostic."
            return
        }
        running = true
        report = "Calling Runtime-owned Rust Metal diagnostic…"
        DispatchQueue.global(qos: .userInitiated).async {
            var buffer = [CChar](repeating: 0, count: 1024)
            let status = buffer.withUnsafeMutableBufferPointer { ptr in
                ixr_runtime_metal_diagnostic(handle, ptr.baseAddress!, ptr.count)
            }
            let text = String(cString: buffer)
            DispatchQueue.main.async {
                report = "Metal status: \(status)\n\(text)"
                running = false
            }
        }
    }
}
