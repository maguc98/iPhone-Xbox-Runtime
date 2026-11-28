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
    @State private var v2AssetProbeCompleted = false
    @State private var runtimeHandle: OpaquePointer?

    var body: some View {
        GeometryReader { geometry in
            VStack(spacing: 12) {
                header
                reportCard(height: max(190, min(geometry.size.height * 0.40, 320)))
                controls
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            .background(Color(uiColor: .systemBackground))
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var header: some View {
        VStack(spacing: 7) {
            HStack(alignment: .center, spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("IXR Runtime")
                        .font(.system(.title2, design: .rounded, weight: .bold))
                    Text("SwiftUI · C ABI · Rust · Metal")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 8)
                HStack(spacing: 6) {
                    Circle().fill(runtimeStarted ? .green : .orange).frame(width: 8, height: 8)
                    Text(runtimeStarted ? "RUNNING" : "STOPPED")
                        .font(.caption.weight(.bold))
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .background(.thinMaterial, in: Capsule())
            }
        }
    }

    private func reportCard(height: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label("Test Output", systemImage: "terminal")
                    .font(.subheadline.weight(.semibold))
                Spacer()
                if running {
                    ProgressView().controlSize(.small)
                    Text("Working")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            ScrollViewReader { proxy in
                ScrollView {
                    Text(report)
                        .font(.system(.footnote, design: .monospaced))
                        .foregroundStyle(.primary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .textSelection(.enabled)
                        .id("latest-report")
                }
                .onChange(of: report) { _ in
                    withAnimation(.easeOut(duration: 0.18)) {
                        proxy.scrollTo("latest-report", anchor: .bottom)
                    }
                }
            }
        }
        .padding(12)
        .frame(height: height)
        .background(Color(uiColor: .secondarySystemBackground), in: RoundedRectangle(cornerRadius: 16))
        .overlay(RoundedRectangle(cornerRadius: 16).stroke(.quaternary, lineWidth: 1))
    }

    private var controls: some View {
        ScrollView {
            LazyVGrid(columns: [GridItem(.flexible(), spacing: 10), GridItem(.flexible(), spacing: 10)], spacing: 10) {
                probeButton("Start Runtime", icon: "play.fill", emphasized: true, disabled: running || runtimeStarted) {
                    startPersistentRuntime()
                }
                probeButton("Stop Runtime", icon: "stop.fill", disabled: running || !runtimeStarted) {
                    stopPersistentRuntime()
                }
                probeButton("Metal Diagnostic", icon: "cube.transparent", disabled: running || !runtimeStarted || runtimeHandle == nil) {
                    runMetalDiagnostic()
                }
                probeButton("File Cache Probe", icon: "doc.text.magnifyingglass", disabled: running || !runtimeStarted || cacheProbeCompleted || runtimeHandle == nil) {
                    runFileCacheProbe()
                }
                probeButton("Stream → Metal", icon: "arrow.down.to.line.compact", disabled: running || !runtimeStarted || streamMetalProbeCompleted || runtimeHandle == nil) {
                    runStreamMetalProbe()
                }
                probeButton("V2 Asset Stream", icon: "shippingbox", disabled: running || !runtimeStarted || v2AssetProbeCompleted || runtimeHandle == nil) {
                    runV2AssetStreamProbe()
                }
                probeButton("Allocate GPU +1", icon: "memorychip", disabled: running || !runtimeStarted || retainedResourceSets >= 8 || runtimeHandle == nil) {
                    runGpuResourceAction(allocate: true, setCount: 1)
                }
                probeButton("Allocate GPU ×4", icon: "square.stack.3d.up", disabled: running || !runtimeStarted || retainedResourceSets > 4 || runtimeHandle == nil) {
                    runGpuResourceAction(allocate: true, setCount: 4)
                }
                probeButton("Release GPU", icon: "arrow.uturn.backward", disabled: running || !runtimeStarted || retainedResourceSets == 0 || runtimeHandle == nil) {
                    runGpuResourceAction(allocate: false)
                }
            }
            .padding(.bottom, 2)
        }
    }

    private func probeButton(_ title: String, icon: String, emphasized: Bool = false, disabled: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Label(title, systemImage: icon)
                .font(.system(.subheadline, weight: .semibold))
                .lineLimit(1)
                .minimumScaleFactor(0.78)
                .frame(maxWidth: .infinity, minHeight: 52)
                .padding(.horizontal, 6)
                .background(emphasized ? Color.accentColor : Color(uiColor: .secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
                .foregroundStyle(emphasized ? Color.white : Color.primary)
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(.quaternary, lineWidth: emphasized ? 0 : 1))
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .opacity(disabled ? 0.48 : 1)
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
                v2AssetProbeCompleted = false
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
            .appendingPathComponent("ixr-stream-metal-\(UUID().uuidString).ixrp")
        do {
            try package.write(to: packageURL, options: .atomic)
        } catch {
            report = "Could not create streaming-to-Metal package: \(error)"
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
            var lines = ["Open status: \(openStatus)", String(cString: message)]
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
                    lines.append("Stream/Metal pass #\(pass): status=\(status) | \(text)")
                    if status != 0 {
                        success = false
                        break
                    }
                }
            }
            DispatchQueue.main.async {
                report = lines.joined(separator: "\n")
                streamMetalProbeCompleted = success
                running = false
            }
        }
    }

    private func runV2AssetStreamProbe() {
        guard let handle = runtimeHandle, runtimeStarted else {
            report = "Start Runtime before running the IXRP v2 asset-stream probe."
            return
        }

        // Two stored chunks form a small self-authored IXRP v2 package.
        // The requested range crosses the 1 KiB boundary and must decode only
        // those two chunks, not materialize the entire package resource.
        let resourceID: UInt64 = 55
        let payload = (0..<2048).map { UInt8($0 % 251) }
        var package = Data()

        func appendLittleEndian<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
            var littleEndian = value.littleEndian
            withUnsafeBytes(of: &littleEndian) { data.append(contentsOf: $0) }
        }

        let payloadOffset: UInt64 = 24
        let tableOffset = payloadOffset + UInt64(payload.count)
        let tableSize: UInt64 = 40 + 2 * 32
        let indexOffset = tableOffset + tableSize

        package.append(contentsOf: [0x49, 0x58, 0x52, 0x50]) // IXRP
        appendLittleEndian(UInt16(2), to: &package) // package version
        appendLittleEndian(UInt16(0), to: &package) // reserved
        appendLittleEndian(UInt32(1), to: &package) // resource count
        appendLittleEndian(UInt32(40), to: &package) // v2 index entry size
        appendLittleEndian(indexOffset, to: &package)
        package.append(contentsOf: payload)

        // IXCT v1 table: 40-byte header, then two 32-byte Stored descriptors.
        package.append(contentsOf: [0x49, 0x58, 0x43, 0x54]) // IXCT
        appendLittleEndian(UInt16(1), to: &package)
        appendLittleEndian(UInt16(0), to: &package)
        appendLittleEndian(resourceID, to: &package)
        appendLittleEndian(UInt64(payload.count), to: &package) // encoded size
        appendLittleEndian(UInt64(payload.count), to: &package) // decoded size
        appendLittleEndian(UInt32(2), to: &package) // chunk count
        appendLittleEndian(UInt32(0), to: &package) // reserved

        for chunkIndex in 0..<2 {
            let chunkOffset = UInt64(chunkIndex * 1024)
            appendLittleEndian(chunkOffset, to: &package) // encoded offset
            appendLittleEndian(UInt32(1024), to: &package) // encoded size
            appendLittleEndian(chunkOffset, to: &package) // decoded offset
            appendLittleEndian(UInt32(1024), to: &package) // decoded size
            package.append(0) // Stored codec
            package.append(contentsOf: [UInt8](repeating: 0, count: 7))
        }

        // v2 trailing index entry: ID, payload offset/size, table offset/size.
        appendLittleEndian(resourceID, to: &package)
        appendLittleEndian(payloadOffset, to: &package)
        appendLittleEndian(UInt64(payload.count), to: &package)
        appendLittleEndian(tableOffset, to: &package)
        appendLittleEndian(tableSize, to: &package)

        let packageURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("ixr-v2-asset-\(UUID().uuidString).ixrp")
        do {
            try package.write(to: packageURL, options: .atomic)
        } catch {
            report = "Could not create IXRP v2 probe package: \(error)"
            return
        }

        running = true
        report = "Opening IXRP v2 package and reading 300 bytes across the 1 KiB chunk boundary…"
        DispatchQueue.global(qos: .userInitiated).async {
            var packageIndex = UInt32.max
            var message = [CChar](repeating: 0, count: 1024)
            let openStatus = withUnsafeMutablePointer(to: &packageIndex) { indexPointer in
                packageURL.path.withCString { pathPointer in
                    message.withUnsafeMutableBufferPointer { messagePointer in
                        ixr_runtime_open_package_v2(
                            handle,
                            pathPointer,
                            indexPointer,
                            messagePointer.baseAddress!,
                            messagePointer.count
                        )
                    }
                }
            }

            var lines = ["Open v2 status: \(openStatus)", String(cString: message)]
            var success = openStatus == 0
            if success {
                let rangeOffset: UInt64 = 900
                var output = [UInt8](repeating: 0, count: 300)
                var readMessage = [CChar](repeating: 0, count: 1024)
                let readStatus = output.withUnsafeMutableBufferPointer { outputPointer in
                    readMessage.withUnsafeMutableBufferPointer { messagePointer in
                        ixr_runtime_read_decoded_range_v2(
                            handle,
                            packageIndex,
                            resourceID,
                            rangeOffset,
                            outputPointer.baseAddress!,
                            outputPointer.count,
                            messagePointer.baseAddress!,
                            messagePointer.count
                        )
                    }
                }
                let expected = Array(payload[Int(rangeOffset)..<Int(rangeOffset) + output.count])
                let matches = output == expected
                let readText = String(cString: readMessage)
                lines.append("Decoded range status: \(readStatus) | bytes_match=\(matches) | \(readText)")
                success = readStatus == 0 && matches && readText.contains("chunks_used=2")
                lines.append("Decoded range expected: bytes=300 | cross_chunk=true | matched=\(matches)")

                if success {
                    // Repeat upload/readback five times to validate transient
                    // texture and CPU staging reservations return to baseline.
                    let stressPasses = 5
                    var passResults: [String] = []
                    var baselineAfterDrop: String?
                    var stableBudget = true
                    var allPasses = true
                    for pass in 1...stressPasses {
                        var metalMessage = [CChar](repeating: 0, count: 1024)
                        let metalStatus = metalMessage.withUnsafeMutableBufferPointer { messagePointer in
                            ixr_runtime_stream_decoded_range_v2_to_metal(
                                handle,
                                packageIndex,
                                resourceID,
                                0,
                                16,
                                32,
                                messagePointer.baseAddress!,
                                messagePointer.count
                            )
                        }
                        let metalText = String(cString: metalMessage)
                        let afterDrop = metalText.components(separatedBy: "shared_budget_after_drop=").last
                            .map { String($0.prefix(while: { $0.isNumber })) } ?? ""
                        if pass == 1 { baselineAfterDrop = afterDrop }
                        if afterDrop != baselineAfterDrop { stableBudget = false }
                        let passOK = metalStatus == 0
                            && metalText.contains("bytes_match=true")
                            && metalText.contains("chunks_used=2")
                            && !afterDrop.isEmpty
                        allPasses = allPasses && passOK
                        passResults.append("V2 Metal pass \(pass)/\(stressPasses): status=\(metalStatus) | bytes_match=\(metalText.contains("bytes_match=true")) | chunks_used=2 | cache_hits=\(metalText.contains("cache_hits=2")) | budget_after_drop=\(afterDrop)")
                        if !passOK { break }
                    }
                    lines.append(contentsOf: passResults)
                    lines.append("V2 METAL STRESS \(allPasses && stableBudget ? "PASS" : "FAIL") | passes=\(passResults.count)/\(stressPasses) | budget_stable=\(stableBudget) | baseline_after_drop=\(baselineAfterDrop ?? "unknown")")
                    success = allPasses && stableBudget && passResults.count == stressPasses
                }
            }

            try? FileManager.default.removeItem(at: packageURL)
            DispatchQueue.main.async {
                report = lines.joined(separator: "\n")
                v2AssetProbeCompleted = success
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
