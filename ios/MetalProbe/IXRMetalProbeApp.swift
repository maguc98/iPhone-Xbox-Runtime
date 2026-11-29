import SwiftUI

@main
struct IXRMetalProbeApp: App {
    var body: some Scene { WindowGroup { RPF9FileInspectorHost { ProbeView() } } }
}

struct ProbeView: View {
    @State private var report = "Runtime 尚未创建。"
    @State private var running = false
    @State private var runtimeStarted = false
    @State private var retainedResourceSets = 0
    @State private var cacheProbeCompleted = false
    @State private var streamMetalProbeCompleted = false
    @State private var v2AssetProbeCompleted = false
    @State private var cpuInterpreterProbeCompleted = false
    @State private var peEntryPointProbeCompleted = false
    @State private var hleImportProbeCompleted = false
    @State private var rpf9HeaderProbeCompleted = false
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
                probeButton("x86-64 CPU Probe", icon: "cpu", disabled: running || !runtimeStarted || cpuInterpreterProbeCompleted || runtimeHandle == nil) {
                    runX86ExecutionProbe()
                }
                probeButton("PE Entry Point", icon: "shippingbox.and.arrow.down", disabled: running || !runtimeStarted || peEntryPointProbeCompleted || runtimeHandle == nil) {
                    runPeEntryPointProbe()
                }
                probeButton("HLE IAT Call", icon: "arrow.turn.down.right", disabled: running || !runtimeStarted || hleImportProbeCompleted || runtimeHandle == nil) {
                    runHLEImportProbe()
                }
                probeButton("RPF9 Header Probe", icon: "doc.text.magnifyingglass", disabled: running || !runtimeStarted || rpf9HeaderProbeCompleted) {
                    runRpf9HeaderProbe()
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
                cpuInterpreterProbeCompleted = false
                peEntryPointProbeCompleted = false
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

        // Three self-authored resources, each stored as two independently
        // addressable 1 KiB chunks. This exercises multi-resource package
        // indexing, sequential range reads, and decoded-chunk cache reuse.
        let resources: [(id: UInt64, payload: [UInt8])] = (0..<3).map { resourceIndex in
            let id = UInt64(55 + resourceIndex)
            let payload = (0..<2048).map { byteIndex in
                UInt8((byteIndex * 13 + resourceIndex * 29) % 251)
            }
            return (id: id, payload: payload)
        }

        func appendLittleEndian<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
            var littleEndian = value.littleEndian
            withUnsafeBytes(of: &littleEndian) { data.append(contentsOf: $0) }
        }

        // Build the file-backed v2 data section first so all payload/table
        // offsets are known before writing the 24-byte header and trailing index.
        let headerSize: UInt64 = 24
        let tableSize: UInt64 = 40 + 2 * 32
        var dataSection = Data()
        var entries: [(id: UInt64, payloadOffset: UInt64, payloadSize: UInt64, tableOffset: UInt64, tableSize: UInt64)] = []

        for resource in resources {
            let payloadOffset = headerSize + UInt64(dataSection.count)
            dataSection.append(contentsOf: resource.payload)
            let tableOffset = headerSize + UInt64(dataSection.count)

            // IXCT v1: 40-byte header followed by two 32-byte Stored descriptors.
            dataSection.append(contentsOf: [0x49, 0x58, 0x43, 0x54]) // IXCT
            appendLittleEndian(UInt16(1), to: &dataSection)
            appendLittleEndian(UInt16(0), to: &dataSection)
            appendLittleEndian(resource.id, to: &dataSection)
            appendLittleEndian(UInt64(resource.payload.count), to: &dataSection) // encoded size
            appendLittleEndian(UInt64(resource.payload.count), to: &dataSection) // decoded size
            appendLittleEndian(UInt32(2), to: &dataSection) // chunk count
            appendLittleEndian(UInt32(0), to: &dataSection) // reserved

            for chunkIndex in 0..<2 {
                let chunkOffset = UInt64(chunkIndex * 1024)
                appendLittleEndian(chunkOffset, to: &dataSection) // encoded offset
                appendLittleEndian(UInt32(1024), to: &dataSection) // encoded size
                appendLittleEndian(chunkOffset, to: &dataSection) // decoded offset
                appendLittleEndian(UInt32(1024), to: &dataSection) // decoded size
                dataSection.append(0) // Stored codec
                dataSection.append(contentsOf: [UInt8](repeating: 0, count: 7))
            }

            entries.append((
                id: resource.id,
                payloadOffset: payloadOffset,
                payloadSize: UInt64(resource.payload.count),
                tableOffset: tableOffset,
                tableSize: tableSize
            ))
        }

        let indexOffset = headerSize + UInt64(dataSection.count)
        var package = Data()
        package.append(contentsOf: [0x49, 0x58, 0x52, 0x50]) // IXRP
        appendLittleEndian(UInt16(2), to: &package) // package version
        appendLittleEndian(UInt16(0), to: &package) // reserved
        appendLittleEndian(UInt32(resources.count), to: &package) // resource count
        appendLittleEndian(UInt32(40), to: &package) // v2 index entry size
        appendLittleEndian(indexOffset, to: &package)
        package.append(dataSection)

        // v2 trailing index: ID, payload offset/size, table offset/size per resource.
        for entry in entries {
            appendLittleEndian(entry.id, to: &package)
            appendLittleEndian(entry.payloadOffset, to: &package)
            appendLittleEndian(entry.payloadSize, to: &package)
            appendLittleEndian(entry.tableOffset, to: &package)
            appendLittleEndian(entry.tableSize, to: &package)
        }

        let packageURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("ixr-v2-multi-resource-\(UUID().uuidString).ixrp")
        do {
            try package.write(to: packageURL, options: .atomic)
        } catch {
            report = "Could not create multi-resource IXRP v2 probe package: \(error)"
            return
        }

        running = true
        report = "Opening 3-resource IXRP v2 package and testing sequential reads, cache reuse and Metal upload…"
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
            var totalChunksUsed = 0

            if success {
                // Read a 300-byte range crossing the 1 KiB boundary in each
                // resource. Each resource should touch exactly two chunks.
                for resource in resources {
                    let rangeOffset: UInt64 = 900
                    var output = [UInt8](repeating: 0, count: 300)
                    var readMessage = [CChar](repeating: 0, count: 1024)
                    let readStatus = output.withUnsafeMutableBufferPointer { outputPointer in
                        readMessage.withUnsafeMutableBufferPointer { messagePointer in
                            ixr_runtime_read_decoded_range_v2(
                                handle,
                                packageIndex,
                                resource.id,
                                rangeOffset,
                                outputPointer.baseAddress!,
                                outputPointer.count,
                                messagePointer.baseAddress!,
                                messagePointer.count
                            )
                        }
                    }
                    let expected = Array(resource.payload[Int(rangeOffset)..<Int(rangeOffset) + output.count])
                    let matches = output == expected
                    let readText = String(cString: readMessage)
                    lines.append("Resource \(resource.id) range: status=\(readStatus) | bytes_match=\(matches) | \(readText)")
                    success = readStatus == 0 && matches && readText.contains("chunks_used=2")
                    if !success { break }
                    totalChunksUsed += 2
                }
                lines.append("V2 MULTI-RESOURCE READ \(success ? "PASS" : "FAIL") | resources=\(success ? resources.count : 0)/\(resources.count) | chunks_used_total=\(totalChunksUsed)")

                // The last resource's two chunks should now be in the shared
                // decoded LRU. Reading it again should be a cache-only hit.
                if success {
                    let cachedResource = resources[2]
                    var cachedOutput = [UInt8](repeating: 0, count: cachedResource.payload.count)
                    var cacheMessage = [CChar](repeating: 0, count: 1024)
                    let cacheStatus = cachedOutput.withUnsafeMutableBufferPointer { outputPointer in
                        cacheMessage.withUnsafeMutableBufferPointer { messagePointer in
                            ixr_runtime_read_decoded_range_v2(
                                handle,
                                packageIndex,
                                cachedResource.id,
                                0,
                                outputPointer.baseAddress!,
                                outputPointer.count,
                                messagePointer.baseAddress!,
                                messagePointer.count
                            )
                        }
                    }
                    let cacheText = String(cString: cacheMessage)
                    let cacheMatches = cachedOutput == cachedResource.payload
                    lines.append("V2 cache repeat: status=\(cacheStatus) | bytes_match=\(cacheMatches) | \(cacheText)")
                    success = cacheStatus == 0
                        && cacheMatches
                        && cacheText.contains("chunks_decoded=0")
                        && cacheText.contains("cache_hits=2")
                }

                if success {
                    // Repeat upload/readback five times. The first resource
                    // was decoded and cached in the sequential-read pass.
                    let stressPasses = 5
                    let textureResource = resources[0]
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
                                textureResource.id,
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

    private func runRpf9HeaderProbe() {
        // This creates temporary self-authored files and sends each through
        // the same URL/FileHandle/Rust path used by the real document picker.
        // It is a file-I/O regression test, not a GTA VI archive sample.
        var valid = [UInt8](repeating: 0, count: 64)
        valid[0] = 0x39
        valid[1] = 0x46
        valid[2] = 0x50
        valid[3] = 0x52
        for index in 4..<64 { valid[index] = UInt8((index * 7) % 256) }

        var invalidMagic = valid
        invalidMagic[0] = 0x52
        invalidMagic[1] = 0x50
        invalidMagic[2] = 0x46
        invalidMagic[3] = 0x37

        let fixtures: [(name: String, bytes: [UInt8], expectedStatus: Int32)] = [
            ("valid-rpf9-fixture.rpf", valid, 0),
            ("truncated-rpf9-fixture.rpf", Array(valid.prefix(63)), 1),
            ("invalid-magic-fixture.rpf", invalidMagic, 2)
        ]

        running = true
        report = "Writing temporary synthetic RPF9 fixtures and reading each file through the production file-inspection path…"

        DispatchQueue.global(qos: .userInitiated).async {
            var lines = ["RPF9 FILE I/O PROBE"]
            var allPassed = true
            var validFileReport: String?

            for fixture in fixtures {
                let url = FileManager.default.temporaryDirectory
                    .appendingPathComponent("ixr-\(UUID().uuidString)-\(fixture.name)")
                do {
                    try Data(fixture.bytes).write(to: url, options: .atomic)
                    let inspection = try RPF9FileInspector.inspect(url: url)
                    let statusMatches = inspection.status == fixture.expectedStatus
                    let bytesMatch = fixture.expectedStatus != 0 || inspection.rawHeader == fixture.bytes
                    let passed = statusMatches && bytesMatch
                    allPassed = allPassed && passed

                    lines.append(
                        "\(fixture.name): \(passed ? "PASS" : "FAIL")"
                        + " | expected_status=\(fixture.expectedStatus)"
                        + " | actual_status=\(inspection.status)"
                        + " | bytes_match=\(bytesMatch)"
                    )
                    lines.append(inspection.message)

                    if fixture.expectedStatus == 0 {
                        validFileReport = inspection.formattedReport
                    }
                } catch {
                    allPassed = false
                    lines.append("\(fixture.name): FAIL | \(error.localizedDescription)")
                }
                try? FileManager.default.removeItem(at: url)
            }

            lines.append(
                "RPF9 FILE I/O \(allPassed ? "PASS" : "FAIL")"
                + " | fixtures=\(fixtures.count)"
                + " | path=FileHandle → Rust C ABI"
            )
            lines.append("Fixture provenance: SELF-AUTHORED TEST BYTES")
            lines.append("Real GTA archive loaded: NO")
            lines.append("TOC / field interpretation: NOT IMPLEMENTED")

            if let validFileReport {
                lines.append("")
                lines.append("VALID FILE REPORT")
                lines.append(validFileReport)
            }

            DispatchQueue.main.async {
                report = lines.joined(separator: "\n")
                rpf9HeaderProbeCompleted = allPassed
                running = false
            }
        }
    }

    private func runX86ExecutionProbe() {
        guard let handle = runtimeHandle, runtimeStarted else {
            report = "Start Runtime before running the x86-64 interpreter probe."
            return
        }

        // Self-authored x86-64 fixture: mov eax, 42; ret.
        // It validates the bounded Rust interpreter bridge only; it is not game code.
        let program: [UInt8] = [0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3]
        var package = Data()
        package.append(contentsOf: [0x49, 0x58, 0x52, 0x50]) // IXRP
        func appendLittleEndian<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
            var littleEndian = value.littleEndian
            withUnsafeBytes(of: &littleEndian) { data.append(contentsOf: $0) }
        }
        appendLittleEndian(UInt16(1), to: &package) // version
        appendLittleEndian(UInt16(0), to: &package) // reserved
        appendLittleEndian(UInt32(1), to: &package) // one resource
        appendLittleEndian(UInt32(16), to: &package) // index offset
        appendLittleEndian(UInt64(7), to: &package) // resource ID
        appendLittleEndian(UInt64(40), to: &package) // payload offset
        appendLittleEndian(UInt64(program.count), to: &package)
        package.append(contentsOf: program)

        let packageURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("ixr-x86-probe-\(UUID().uuidString).ixrp")
        do {
            try package.write(to: packageURL, options: .atomic)
        } catch {
            report = "Could not create x86-64 execution fixture: \(error)"
            return
        }

        running = true
        report = "Opening a self-authored IXRP resource and executing six bytes through the bounded Rust x86-64 interpreter…"
        DispatchQueue.global(qos: .userInitiated).async {
            var packageIndex = UInt32.max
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

            var lines = ["Package open status: \(openStatus)", String(cString: message)]
            var executeStatus: Int32 = 2
            var resultRAX: UInt64 = 0
            var resultRIP: UInt64 = 0
            var resultBytes = 0

            if openStatus == 0 {
                executeStatus = message.withUnsafeMutableBufferPointer { messagePointer in
                    withUnsafeMutablePointer(to: &resultRAX) { raxPointer in
                        withUnsafeMutablePointer(to: &resultRIP) { ripPointer in
                            withUnsafeMutablePointer(to: &resultBytes) { bytesPointer in
                                ixr_runtime_execute_x86_64_resource(
                                    handle,
                                    packageIndex,
                                    7,
                                    16,
                                    raxPointer,
                                    ripPointer,
                                    bytesPointer,
                                    messagePointer.baseAddress!,
                                    messagePointer.count
                                )
                            }
                        }
                    }
                }
            }

            lines.append("Interpreter status: \(executeStatus)")
            lines.append(String(cString: message))
            lines.append("Result: RAX=\(resultRAX) | RIP=\(resultRIP) | program_bytes=\(resultBytes)")
            lines.append("Expected: RAX=42 | RIP=0x40000006 | program_bytes=6")
            lines.append("Fixture provenance: SELF-AUTHORED TEST PROGRAM")
            lines.append("GTA VI code executed: NO")

            try? FileManager.default.removeItem(at: packageURL)
            let passed = openStatus == 0
                && executeStatus == 0
                && resultRAX == 42
                && resultRIP == (UInt64(0x4000_0000) + UInt64(program.count))
                && resultBytes == program.count
            DispatchQueue.main.async {
                report = lines.joined(separator: "\n")
                cpuInterpreterProbeCompleted = passed
                running = false
            }
        }
    }

    private func makeSyntheticPE32PlusFixture() -> Data {
        // Minimal AMD64 PE32+ image with one executable .text section.
        // Entry point: mov eax, 42 ; ret. All bytes are self-authored.
        var image = Data(repeating: 0, count: 0x400)
        func writeLE<T: FixedWidthInteger>(_ value: T, at offset: Int) {
            var littleEndian = value.littleEndian
            withUnsafeBytes(of: &littleEndian) { rawBytes in
                image.replaceSubrange(offset..<(offset + rawBytes.count), with: rawBytes)
            }
        }

        let peOffset = 0x80
        let coffOffset = peOffset + 4
        let optionalOffset = coffOffset + 20
        let sectionOffset = optionalOffset + 0xF0

        image.replaceSubrange(0..<2, with: [0x4D, 0x5A]) // MZ
        writeLE(UInt32(peOffset), at: 0x3C)
        image.replaceSubrange(peOffset..<(peOffset + 4), with: [0x50, 0x45, 0x00, 0x00])

        writeLE(UInt16(0x8664), at: coffOffset) // IMAGE_FILE_MACHINE_AMD64
        writeLE(UInt16(1), at: coffOffset + 2) // one section
        writeLE(UInt16(0xF0), at: coffOffset + 16) // optional-header size
        writeLE(UInt16(0x0022), at: coffOffset + 18)

        writeLE(UInt16(0x020B), at: optionalOffset) // PE32+
        writeLE(UInt32(0x1000), at: optionalOffset + 16) // entry-point RVA
        writeLE(UInt64(0x1_4000_0000), at: optionalOffset + 24) // ImageBase
        writeLE(UInt32(0x1000), at: optionalOffset + 32) // SectionAlignment
        writeLE(UInt32(0x0200), at: optionalOffset + 36) // FileAlignment
        writeLE(UInt32(0x2000), at: optionalOffset + 56) // SizeOfImage
        writeLE(UInt32(0x0200), at: optionalOffset + 60) // SizeOfHeaders
        writeLE(UInt32(16), at: optionalOffset + 108) // NumberOfRvaAndSizes

        image.replaceSubrange(sectionOffset..<(sectionOffset + 8), with: [
            0x2E, 0x74, 0x65, 0x78, 0x74, 0x00, 0x00, 0x00
        ]) // .text
        writeLE(UInt32(0x300), at: sectionOffset + 8) // VirtualSize
        writeLE(UInt32(0x1000), at: sectionOffset + 12) // VirtualAddress
        writeLE(UInt32(0x0200), at: sectionOffset + 16) // SizeOfRawData
        writeLE(UInt32(0x0200), at: sectionOffset + 20) // PointerToRawData
        writeLE(UInt32(0x6000_0000), at: sectionOffset + 36) // execute + read

        image.replaceSubrange(0x200..<0x206, with: [
            0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3
        ])
        return image
    }

    private func makeSyntheticPE32PlusHLEFixture() -> Data {
        // Two-section AMD64 PE32+ image with KERNEL32!Sleep imported by name
        // and ordinal 7. Entry code calls the named import through its IAT slot.
        var image = Data(repeating: 0, count: 0x800)
        func writeLE<T: FixedWidthInteger>(_ value: T, at offset: Int) {
            var littleEndian = value.littleEndian
            withUnsafeBytes(of: &littleEndian) { rawBytes in
                image.replaceSubrange(offset..<(offset + rawBytes.count), with: rawBytes)
            }
        }

        let peOffset = 0x80
        let coffOffset = peOffset + 4
        let optionalOffset = coffOffset + 20
        let sectionOffset = optionalOffset + 0xF0

        image.replaceSubrange(0..<2, with: [0x4D, 0x5A]) // MZ
        writeLE(UInt32(peOffset), at: 0x3C)
        image.replaceSubrange(peOffset..<(peOffset + 4), with: [0x50, 0x45, 0x00, 0x00])
        writeLE(UInt16(0x8664), at: coffOffset)
        writeLE(UInt16(2), at: coffOffset + 2)
        writeLE(UInt16(0xF0), at: coffOffset + 16)
        writeLE(UInt16(0x0022), at: coffOffset + 18)

        writeLE(UInt16(0x020B), at: optionalOffset)
        writeLE(UInt32(0x1000), at: optionalOffset + 16)
        writeLE(UInt64(0x1_4000_0000), at: optionalOffset + 24)
        writeLE(UInt32(0x1000), at: optionalOffset + 32)
        writeLE(UInt32(0x0200), at: optionalOffset + 36)
        writeLE(UInt32(0x3000), at: optionalOffset + 56)
        writeLE(UInt32(0x0200), at: optionalOffset + 60)
        writeLE(UInt32(16), at: optionalOffset + 108)
        writeLE(UInt32(0x2040), at: optionalOffset + 120) // Import directory RVA
        writeLE(UInt32(0x28), at: optionalOffset + 124) // One descriptor + terminator

        // Executable .text section.
        image.replaceSubrange(sectionOffset..<(sectionOffset + 8), with: [
            0x2E, 0x74, 0x65, 0x78, 0x74, 0x00, 0x00, 0x00
        ])
        writeLE(UInt32(0x300), at: sectionOffset + 8)
        writeLE(UInt32(0x1000), at: sectionOffset + 12)
        writeLE(UInt32(0x0200), at: sectionOffset + 16)
        writeLE(UInt32(0x0200), at: sectionOffset + 20)
        writeLE(UInt32(0x6000_0000), at: sectionOffset + 36)

        // Writable .idata section.
        let idataSection = sectionOffset + 40
        image.replaceSubrange(idataSection..<(idataSection + 8), with: [
            0x2E, 0x69, 0x64, 0x61, 0x74, 0x61, 0x00, 0x00
        ])
        writeLE(UInt32(0x400), at: idataSection + 8)
        writeLE(UInt32(0x2000), at: idataSection + 12)
        writeLE(UInt32(0x0400), at: idataSection + 16)
        writeLE(UInt32(0x0400), at: idataSection + 20)
        writeLE(UInt32(0xC000_0040), at: idataSection + 36)

        // mov rbx, 0x1400020A0 ; call qword ptr [rbx] ; ret
        image.replaceSubrange(0x200..<0x202, with: [0x48, 0xBB])
        writeLE(UInt64(0x1_4000_20A0), at: 0x202)
        image.replaceSubrange(0x20A..<0x20D, with: [0xFF, 0x13, 0xC3])

        // IMAGE_IMPORT_DESCRIPTOR and its all-zero terminator.
        writeLE(UInt32(0x2080), at: 0x440) // OriginalFirstThunk
        writeLE(UInt32(0x20C0), at: 0x44C) // DLL name
        writeLE(UInt32(0x20A0), at: 0x450) // FirstThunk / IAT

        // Name import, ordinal import, and thunk terminator.
        writeLE(UInt64(0x2100), at: 0x480)
        writeLE(UInt64(0x8000_0000_0000_0007), at: 0x488)
        writeLE(UInt64(0), at: 0x490)
        image.replaceSubrange(0x4C0..<0x4CD, with: Array("KERNEL32.dll\0".utf8))
        writeLE(UInt16(0x42), at: 0x500)
        image.replaceSubrange(0x502..<0x508, with: Array("Sleep\0".utf8))
        return image
    }

    private func runPeEntryPointProbe() {
        guard let handle = runtimeHandle, runtimeStarted else {
            report = "Start Runtime before running the PE entry-point probe."
            return
        }

        let image = makeSyntheticPE32PlusFixture()
        running = true
        report = "Mapping a self-authored AMD64 PE32+ image and executing its .text entry point…"
        DispatchQueue.global(qos: .userInitiated).async {
            var entryPoint: UInt64 = 0
            var finalInstructionPointer: UInt64 = 0
            var rax: UInt64 = 0
            var executableBytes = 0
            var message = [CChar](repeating: 0, count: 1536)

            let status = image.withUnsafeBytes { imageBytes in
                message.withUnsafeMutableBufferPointer { messagePointer in
                    withUnsafeMutablePointer(to: &entryPoint) { entryPointer in
                        withUnsafeMutablePointer(to: &finalInstructionPointer) { finalPointer in
                            withUnsafeMutablePointer(to: &rax) { raxPointer in
                                withUnsafeMutablePointer(to: &executableBytes) { sizePointer in
                                    ixr_runtime_execute_pe32_plus_image(
                                        handle,
                                        imageBytes.bindMemory(to: UInt8.self).baseAddress!,
                                        imageBytes.count,
                                        16,
                                        entryPointer,
                                        finalPointer,
                                        raxPointer,
                                        sizePointer,
                                        messagePointer.baseAddress!,
                                        messagePointer.count
                                    )
                                }
                            }
                        }
                    }
                }
            }

            let text = String(cString: message)
            let passed = status == 0
                && entryPoint == 0x1_4000_1000
                && finalInstructionPointer == 0x1_4000_1006
                && rax == 42
                && executableBytes == 0x300
            let lines = [
                "PE32+ ENTRY-POINT PROBE \(passed ? "PASS" : "FAIL")",
                "Status: \(status)",
                text,
                "Result: entry=0x\(String(entryPoint, radix: 16)) | final_rip=0x\(String(finalInstructionPointer, radix: 16)) | RAX=\(rax) | executable_bytes=\(executableBytes)",
                "Expected: entry=0x140001000 | final_rip=0x140001006 | RAX=42 | executable_bytes=768",
                "Fixture provenance: SELF-AUTHORED PE32+ TEST IMAGE",
                "Imports resolved: NO",
                "GTA VI code executed: NO"
            ]

            DispatchQueue.main.async {
                report = lines.joined(separator: "\n")
                peEntryPointProbeCompleted = passed
                running = false
            }
        }
    }

    private func runHLEImportProbe() {
        guard let handle = runtimeHandle, runtimeStarted else {
            report = "Start Runtime before running the HLE import probe."
            return
        }

        let image = makeSyntheticPE32PlusHLEFixture()
        let module = Array("KERNEL32.dll".utf8)
        let importName = Array("Sleep".utf8)
        let shimCode: [UInt8] = [0xB8, 42, 0, 0, 0, 0xC3] // mov eax,42 ; ret
        running = true
        report = "Registering synthetic HLE imports, installing RX shims, and executing PE entry code…"

        DispatchQueue.global(qos: .userInitiated).async {
            var message = [CChar](repeating: 0, count: 1536)
            var lines = ["HLE IAT CALL PROBE"]
            var setupPassed = true

            let namedStatus = module.withUnsafeBufferPointer { modulePointer in
                importName.withUnsafeBufferPointer { namePointer in
                    message.withUnsafeMutableBufferPointer { messagePointer in
                        ixr_runtime_hle_register_name(
                            handle,
                            modulePointer.baseAddress!,
                            modulePointer.count,
                            namePointer.baseAddress!,
                            namePointer.count,
                            11,
                            messagePointer.baseAddress!,
                            messagePointer.count
                        )
                    }
                }
            }
            lines.append("Named import registration: status=\(namedStatus) | \(String(cString: message))")
            setupPassed = setupPassed && namedStatus == 0

            let ordinalStatus = module.withUnsafeBufferPointer { modulePointer in
                message.withUnsafeMutableBufferPointer { messagePointer in
                    ixr_runtime_hle_register_ordinal(
                        handle,
                        modulePointer.baseAddress!,
                        modulePointer.count,
                        7,
                        12,
                        messagePointer.baseAddress!,
                        messagePointer.count
                    )
                }
            }
            lines.append("Ordinal import registration: status=\(ordinalStatus) | \(String(cString: message))")
            setupPassed = setupPassed && ordinalStatus == 0

            var namedShimAddress: UInt64 = 0
            let namedShimStatus = shimCode.withUnsafeBufferPointer { codePointer in
                message.withUnsafeMutableBufferPointer { messagePointer in
                    withUnsafeMutablePointer(to: &namedShimAddress) { addressPointer in
                        ixr_runtime_hle_install_shim(
                            handle,
                            11,
                            codePointer.baseAddress!,
                            codePointer.count,
                            addressPointer,
                            messagePointer.baseAddress!,
                            messagePointer.count
                        )
                    }
                }
            }
            lines.append("Named shim install: status=\(namedShimStatus) | address=0x\(String(namedShimAddress, radix: 16)) | \(String(cString: message))")
            setupPassed = setupPassed && namedShimStatus == 0

            var ordinalShimAddress: UInt64 = 0
            let ordinalShimStatus = shimCode.withUnsafeBufferPointer { codePointer in
                message.withUnsafeMutableBufferPointer { messagePointer in
                    withUnsafeMutablePointer(to: &ordinalShimAddress) { addressPointer in
                        ixr_runtime_hle_install_shim(
                            handle,
                            12,
                            codePointer.baseAddress!,
                            codePointer.count,
                            addressPointer,
                            messagePointer.baseAddress!,
                            messagePointer.count
                        )
                    }
                }
            }
            lines.append("Ordinal shim install: status=\(ordinalShimStatus) | address=0x\(String(ordinalShimAddress, radix: 16)) | \(String(cString: message))")
            setupPassed = setupPassed && ordinalShimStatus == 0

            var entryPoint: UInt64 = 0
            var finalInstructionPointer: UInt64 = 0
            var rax: UInt64 = 0
            var executableBytes = 0
            var executeStatus: Int32 = -1
            if setupPassed {
                executeStatus = image.withUnsafeBytes { imageBytes in
                    message.withUnsafeMutableBufferPointer { messagePointer in
                        withUnsafeMutablePointer(to: &entryPoint) { entryPointer in
                            withUnsafeMutablePointer(to: &finalInstructionPointer) { finalPointer in
                                withUnsafeMutablePointer(to: &rax) { raxPointer in
                                    withUnsafeMutablePointer(to: &executableBytes) { sizePointer in
                                        ixr_runtime_execute_pe32_plus_image(
                                            handle,
                                            imageBytes.bindMemory(to: UInt8.self).baseAddress!,
                                            imageBytes.count,
                                            32,
                                            entryPointer,
                                            finalPointer,
                                            raxPointer,
                                            sizePointer,
                                            messagePointer.baseAddress!,
                                            messagePointer.count
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }
            lines.append("PE execution: status=\(executeStatus) | \(String(cString: message))")
            lines.append("Result: entry=0x\(String(entryPoint, radix: 16)) | final_rip=0x\(String(finalInstructionPointer, radix: 16)) | RAX=\(rax) | executable_bytes=\(executableBytes)")
            lines.append("Expected: RAX=42 | named and ordinal IAT imports resolved | guest CALL/RET completed")
            lines.append("Named shim address: 0x\(String(namedShimAddress, radix: 16))")
            lines.append("Ordinal shim address: 0x\(String(ordinalShimAddress, radix: 16))")
            lines.append("Fixture provenance: SELF-AUTHORED PE32+ TEST IMAGE")
            lines.append("Windows Sleep API semantics implemented: NO")
            lines.append("GTA VI code executed: NO")

            let passed = setupPassed
                && executeStatus == 0
                && namedShimAddress != 0
                && ordinalShimAddress != 0
                && namedShimAddress != ordinalShimAddress
                && entryPoint == 0x1_4000_1000
                && finalInstructionPointer == 0x1_4000_100D
                && rax == 42
                && executableBytes == 0x300

            DispatchQueue.main.async {
                report = lines.joined(separator: "\n")
                hleImportProbeCompleted = passed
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
