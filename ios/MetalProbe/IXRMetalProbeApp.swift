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
    @State private var cacheProbeCompleted = false
    @State private var streamMetalProbeCompleted = false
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
                    runFileCacheProbe()
                } label: {
                    Label("Run File Cache Probe", systemImage: "doc.text.magnifyingglass")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.bordered)
                .disabled(running || !runtimeStarted || cacheProbeCompleted || runtimeHandle == nil)

                Button {
                    runStreamMetalProbe()
                } label: {
                    Label("Run Streaming → Metal Probe", systemImage: "arrow.down.to.line.compact")
                        .frame(maxWidth: .infinity).padding()
                }
                .buttonStyle(.bordered)
                .disabled(running || !runtimeStarted || streamMetalProbeCompleted || runtimeHandle == nil)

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
                cacheProbeCompleted = false
                streamMetalProbeCompleted = false
                report = "Stop status: \(status)\n\(text)\nRuntime handle destroyed; next start will create a fresh Runtime."
                running = false
            }
        }
    }

    private func runFileCacheProbe() {
        guard let handle = runtimeHandle, runtimeStarted else {
            report = "Start Runtime before running the file cache probe."
            return
        }

        // Self-authored IXRP v1 fixture: one resource (ID 7) containing UTF-8 test bytes.
        let payload = Array("IXR file cache probe".utf8)
        var package = Data()
        package.append(contentsOf: [0x49, 0x58, 0x52, 0x50]) // IXRP magic

        func appendLittleEndian<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
            var littleEndian = value.littleEndian
            withUnsafeBytes(of: &littleEndian) { data.append(contentsOf: $0) }
        }

        appendLittleEndian(UInt16(1), to: &package) // version
        appendLittleEndian(UInt16(0), to: &package) // reserved
        appendLittleEndian(UInt32(1), to: &package) // resource count
        appendLittleEndian(UInt32(16), to: &package) // index offset
        appendLittleEndian(UInt64(7), to: &package) // resource ID
        appendLittleEndian(UInt64(40), to: &package) // payload offset
        appendLittleEndian(UInt64(payload.count), to: &package)
        package.append(contentsOf: payload)

        let packageURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("ixr-cache-probe-\(UUID().uuidString).ixrp")
        do {
            try package.write(to: packageURL, options: .atomic)
        } catch {
            report = "Could not create IXRP probe package: \(error)"
            return
        }

        running = true
        report = "Opening self-authored IXRP package and reading the same range twice…"
        DispatchQueue.global(qos: .userInitiated).async {
            var packageIndex: UInt32 = UInt32.max
            var message = [CChar](repeating: 0, count: 1024)
            let openStatus = withUnsafeMutablePointer(to: &packageIndex) { indexPointer in
                packageURL.path.withCString { pathPointer in
                    message.withUnsafeMutableBufferPointer { messagePointer in
                        ixr_runtime_open_package(
                            handle,
                            pathPointer,
                            indexPointer,
                            messagePointer.baseAddress!,
                            messagePointer.count
                        )
                    }
                }
            }
            var lines = ["Open status: \(openStatus)", String(cString: message)]
            var successful = openStatus == 0

            if successful {
                for pass in 1...2 {
                    var output = [UInt8](repeating: 0, count: payload.count)
                    var readMessage = [CChar](repeating: 0, count: 1024)
                    let status = output.withUnsafeMutableBufferPointer { outputPointer in
                        readMessage.withUnsafeMutableBufferPointer { messagePointer in
                            ixr_runtime_read_resource_range(
                                handle,
                                packageIndex,
                                7,
                                0,
                                outputPointer.baseAddress!,
                                outputPointer.count,
                                messagePointer.baseAddress!,
                                messagePointer.count
                            )
                        }
                    }
                    let text = String(cString: readMessage)
                    let value = String(decoding: output, as: UTF8.self)
                    lines.append("Read #\(pass): status=\(status) | \(text) | data=\(value)")
                    if status != 0 {
                        successful = false
                        break
                    }
                }
            }

            DispatchQueue.main.async {
                report = lines.joined(separator: "\n")
                cacheProbeCompleted = successful
                running = false
            }
        }
    }

    private func runStreamMetalProbe() {
        guard let handle = runtimeHandle, runtimeStarted else {
            report = "Start Runtime before running the streaming-to-Metal probe."
            return
        }

        // Self-authored 16×16 BGRA8 pattern stored as one IXRP resource.
        let width: UInt32 = 16
        let height: UInt32 = 16
        let resourceID: UInt64 = 8
        let pixelBytes = (0..<Int(width * height)).flatMap { index -> [UInt8] in
            let x = index % Int(width)
            let y = index / Int(width)
            return [UInt8((x * 13 + y * 7) % 256),
                    UInt8((x * 5 + y * 17) % 256),
                    UInt8((x * 19 + y * 3) % 256),
                    255]
        }
        var package = Data()
        package.append(contentsOf: [0x49, 0x58, 0x52, 0x50]) // IXRP magic
        func appendLittleEndian<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
            var littleEndian = value.littleEndian
            withUnsafeBytes(of: &littleEndian) { data.append(contentsOf: $0) }
        }
        appendLittleEndian(UInt16(1), to: &package)
        appendLittleEndian(UInt16(0), to: &package)
        appendLittleEndian(UInt32(1), to: &package)
        appendLittleEndian(UInt32(16), to: &package)
        appendLittleEndian(resourceID, to: &package)
        appendLittleEndian(UInt64(40), to: &package)
        appendLittleEndian(UInt64(pixelBytes.count), to: &package)
        package.append(contentsOf: pixelBytes)

        let packageURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("ixr-stream-metal-\\(UUID().uuidString).ixrp")
        do {
            try package.write(to: packageURL, options: .atomic)
        } catch {
            report = "Could not create streaming-to-Metal package: \\(error)"
            return
        }

        running = true
        report = "Opening 16×16 BGRA8 IXRP fixture; stream/upload/readback will run twice…"
        DispatchQueue.global(qos: .userInitiated).async {
            var packageIndex: UInt32 = UInt32.max
            var message = [CChar](repeating: 0, count: 1024)
            let openStatus = withUnsafeMutablePointer(to: &packageIndex) { indexPointer in
                packageURL.path.withCString { pathPointer in
                    message.withUnsafeMutableBufferPointer { messagePointer in
                        ixr_runtime_open_package(
                            handle,
                            pathPointer,
                            indexPointer,
                            messagePointer.baseAddress!,
                            messagePointer.count
                        )
                    }
                }
            }
            var lines = ["Open status: \\(openStatus)", String(cString: message)]
            var success = openStatus == 0
            if success {
                for pass in 1...2 {
                    var readMessage = [CChar](repeating: 0, count: 1024)
                    let status = readMessage.withUnsafeMutableBufferPointer { messagePointer in
                        ixr_runtime_stream_resource_to_metal(
                            handle,
                            packageIndex,
                            resourceID,
                            width,
                            height,
                            messagePointer.baseAddress!,
                            messagePointer.count
                        )
                    }
                    let text = String(cString: readMessage)
                    lines.append("Stream/Metal pass #\\(pass): status=\\(status) | \\(text)")
                    if status != 0 {
                        success = false
                        break
                    }
                }
            }
            DispatchQueue.main.async {
                report = lines.joined(separator: "\\n")
                streamMetalProbeCompleted = success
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
