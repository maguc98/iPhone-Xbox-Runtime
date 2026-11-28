import SwiftUI

@main
struct IXRMetalProbeApp: App {
    var body: some Scene { WindowGroup { ProbeView() } }
}

struct ProbeView: View {
    @State private var report = "Tap Run Rust Metal Diagnostic."
    @State private var running = false

    var body: some View {
        VStack(spacing: 18) {
            Text("IXR Rust Metal")
                .font(.largeTitle.weight(.bold))
            Text("SwiftUI → C ABI → Rust → MetalBackend")
                .font(.subheadline).foregroundStyle(.secondary)
            ScrollView {
                Text(report)
                    .font(.system(.body, design: .monospaced))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding()
                    .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 16))
            }
            Button {
                runDiagnostic()
            } label: {
                Label(running ? "Running…" : "Run Rust Metal Diagnostic", systemImage: "play.fill")
                    .frame(maxWidth: .infinity).padding()
            }
            .buttonStyle(.borderedProminent)
            .disabled(running)
        }
        .padding()
    }

    private func runDiagnostic() {
        running = true
        report = "Calling Rust FFI…"
        DispatchQueue.global(qos: .userInitiated).async {
            var buffer = [CChar](repeating: 0, count: 1024)
            let abi = ixr_ffi_abi_version()
            let ping = ixr_ffi_ping()
            let status = buffer.withUnsafeMutableBufferPointer { ptr in
                ixr_metal_diagnostic(ptr.baseAddress, ptr.count)
            }
            let message = String(cString: buffer)
            let result = """
            ABI version: \(abi)
            Ping: 0x\(String(ping, radix: 16).uppercased())
            Status code: \(status)
            \(message)
            """
            DispatchQueue.main.async {
                report = result
                running = false
            }
        }
    }
}
