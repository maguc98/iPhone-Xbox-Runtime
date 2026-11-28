import SwiftUI

@main
struct IXRMetalProbeApp: App {
    var body: some Scene { WindowGroup { ProbeView() } }
}

struct ProbeView: View {
    @State private var report = "Runtime 尚未创建。"
    @State private var running = false
    @State private var runtimeStarted = false
    @State private var runtimeHandle: UnsafeMutablePointer<IXRRuntimeHandle>?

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
                .disabled(running)
            }
        }
        .padding()
    }

    private func startPersistentRuntime() {
        running = true
        report = "Creating persistent Rust Runtime…"
        DispatchQueue.global(qos: .userInitiated).async {
            var buffer = [CChar](repeating: 0, count: 1024)
            let handle = runtimeHandle ?? ixr_runtime_create()
            let status = buffer.withUnsafeMutableBufferPointer { ptr in
                ixr_runtime_start(handle, ptr.baseAddress!, ptr.count)
            }
            let text = String(cString: buffer)
            DispatchQueue.main.async {
                runtimeHandle = handle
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
            DispatchQueue.main.async {
                runtimeStarted = false
                report = "Stop status: \(status)\n\(text)"
                running = false
            }
        }
    }

    private func runMetalDiagnostic() {
        running = true
        report = "Calling Rust Metal diagnostic…"
        DispatchQueue.global(qos: .userInitiated).async {
            var buffer = [CChar](repeating: 0, count: 1024)
            let status = buffer.withUnsafeMutableBufferPointer { ptr in
                ixr_metal_diagnostic(ptr.baseAddress!, ptr.count)
            }
            let text = String(cString: buffer)
            DispatchQueue.main.async {
                report = "Metal status: \(status)\n\(text)"
                running = false
            }
        }
    }
}
