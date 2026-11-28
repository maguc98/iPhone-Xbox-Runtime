import SwiftUI

@main
struct IXRMetalProbeApp: App {
    var body: some Scene { WindowGroup { ProbeView() } }
}

struct ProbeView: View {
    @State private var report = "选择测试：Runtime Bootstrap 或 Metal 渲染验证。"
    @State private var running = false

    var body: some View {
        VStack(spacing: 18) {
            Text("IXR Runtime")
                .font(.largeTitle.weight(.bold))
            Text("SwiftUI → C ABI → Rust Runtime → Metal")
                .font(.subheadline).foregroundStyle(.secondary)
            ScrollView {
                Text(report)
                    .font(.system(.body, design: .monospaced))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding()
                    .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 16))
            }
            VStack(spacing: 12) {
                Button {
                    runRuntimeSmokeTest()
                } label: {
                    Label(running ? "Running…" : "Run Runtime Bootstrap", systemImage: "cpu")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.borderedProminent)
                .disabled(running)

                Button {
                    runMetalDiagnostic()
                } label: {
                    Label("Run Metal Render Diagnostic", systemImage: "cube.transparent")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.bordered)
                .disabled(running)
            }
        }
        .padding()
    }

    private func runRuntimeSmokeTest() {
        run(title: "Runtime Smoke Test") { buffer in
            ixr_runtime_smoke_test(buffer, 1024)
        }
    }

    private func runMetalDiagnostic() {
        run(title: "Metal Render Diagnostic") { buffer in
            ixr_metal_diagnostic(buffer, 1024)
        }
    }

    private func run(title: String, call: @escaping (UnsafeMutablePointer<CChar>, Int) -> Int32) {
        running = true
        report = "\(title)\nCalling Rust FFI…"
        DispatchQueue.global(qos: .userInitiated).async {
            var buffer = [CChar](repeating: 0, count: 1024)
            let abi = ixr_ffi_abi_version()
            let ping = ixr_ffi_ping()
            let status = buffer.withUnsafeMutableBufferPointer { ptr in
                call(ptr.baseAddress!, ptr.count)
            }
            let message = String(cString: buffer)
            let result = """
            Test: \(title)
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
