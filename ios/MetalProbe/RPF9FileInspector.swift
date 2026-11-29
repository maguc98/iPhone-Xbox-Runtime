import SwiftUI
import UniformTypeIdentifiers

struct RPF9FileInspection {
    let fileName: String
    let fileSize: UInt64
    let bytesRead: [UInt8]
    let status: Int32
    let message: String
    let rawHeader: [UInt8]
    let regionStatus: Int32
    let regionMessage: String

    var formattedReport: String {
        let shownBytes = status == 0 ? rawHeader : bytesRead
        let dump = stride(from: 0, to: shownBytes.count, by: 16).map { offset in
            let end = min(offset + 16, shownBytes.count)
            let bytes = shownBytes[offset..<end].map { String(format: "%02X", $0) }
            return String(format: "%04X: %@", offset, bytes.joined(separator: " "))
        }.joined(separator: "\n")

        return [
            "File: \(fileName)",
            fileName.hasPrefix("[SYNTHETIC]") ? "Sample type: SYNTHETIC TEST DATA — not a game archive." : "Sample type: USER-PROVIDED FILE.",
            "File size: \(fileSize) bytes",
            "Header bytes read: \(bytesRead.count)/64",
            "Inspector status: \(status)",
            message,
            status == 0 ? "Validated raw 64-byte header:\n\(dump)"
                        : "Available leading bytes:\n\(dump.isEmpty ? "(empty file)" : dump)",
            "",
            "Region inventory status: \(regionStatus)",
            regionMessage,
            "Region inventory uses file length only; it does not decode disputed header fields.",
            "TOC parsing / field interpretation: NOT IMPLEMENTED.",
            "Archive payload: NOT READ."
        ].joined(separator: "\n")
    }
}

/// Shared file-to-Rust inspection path used by both the document picker and
/// the on-device file-I/O regression probe. It reads no more than 64 bytes.
enum RPF9FileInspector {
    static func inspect(url: URL) throws -> RPF9FileInspection {
        let hasScopedAccess = url.startAccessingSecurityScopedResource()
        defer {
            if hasScopedAccess {
                url.stopAccessingSecurityScopedResource()
            }
        }

        let attributes = try FileManager.default.attributesOfItem(atPath: url.path)
        let fileSize = (attributes[.size] as? NSNumber)?.uint64Value ?? 0

        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        let data = try file.read(upToCount: 64) ?? Data()
        return inspect(
            data: Array(data),
            fileName: url.lastPathComponent,
            fileSize: fileSize
        )
    }

    static func inspect(data: [UInt8], fileName: String, fileSize: UInt64) -> RPF9FileInspection {
        // Rust's slice constructor requires a non-null pointer, including for
        // a zero-length input. Keep the logical length at zero for empty files.
        var input = data
        if input.isEmpty { input = [0] }

        var rawHeader = [UInt8](repeating: 0, count: 64)
        var message = [CChar](repeating: 0, count: 512)
        let status = input.withUnsafeBufferPointer { inputBuffer in
            rawHeader.withUnsafeMutableBufferPointer { rawBuffer in
                message.withUnsafeMutableBufferPointer { messageBuffer in
                    ixr_rpf9_inspect_header(
                        inputBuffer.baseAddress!,
                        data.count,
                        rawBuffer.baseAddress!,
                        rawBuffer.count,
                        messageBuffer.baseAddress!,
                        messageBuffer.count
                    )
                }
            }
        }

        let regionStatus: Int32
        let regionSummary: String

        if status == 0 {
            var headerOffset: UInt64 = 0
            var headerLength: UInt64 = 0
            var remainderOffset: UInt64 = 0
            var remainderLength: UInt64 = 0
            var regionMessage = [CChar](repeating: 0, count: 512)
            regionStatus = regionMessage.withUnsafeMutableBufferPointer { messageBuffer in
                withUnsafeMutablePointer(to: &headerOffset) { headerOffsetPointer in
                    withUnsafeMutablePointer(to: &headerLength) { headerLengthPointer in
                        withUnsafeMutablePointer(to: &remainderOffset) { remainderOffsetPointer in
                            withUnsafeMutablePointer(to: &remainderLength) { remainderLengthPointer in
                                ixr_rpf9_inspect_regions(
                                    fileSize,
                                    headerOffsetPointer,
                                    headerLengthPointer,
                                    remainderOffsetPointer,
                                    remainderLengthPointer,
                                    messageBuffer.baseAddress!,
                                    messageBuffer.count
                                )
                            }
                        }
                    }
                }
            }
            regionSummary = String(cString: regionMessage)
                + " | header_offset=\(headerOffset)"
                + " | header_length=\(headerLength)"
                + " | opaque_offset=\(remainderOffset)"
                + " | opaque_length=\(remainderLength)"
        } else {
            regionStatus = -1
            regionSummary = "NOT RUN | header validation did not pass; no RPF9 region inventory was produced."
        }

        return RPF9FileInspection(
            fileName: fileName,
            fileSize: fileSize,
            bytesRead: data,
            status: status,
            message: String(cString: message),
            rawHeader: rawHeader,
            regionStatus: regionStatus,
            regionMessage: regionSummary
        )
    }
}

/// Adds a read-only file picker for inspecting the fixed RPF9 header.
/// The selected archive is never modified and only its first 64 bytes are read.
struct RPF9FileInspectorHost<Content: View>: View {
    private let content: Content
    @State private var isImporting = false
    @State private var isInspecting = false
    @State private var report: String?

    init(@ViewBuilder content: () -> Content) {
        self.content = content()
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Label("RPF9 · Read-only", systemImage: "doc.text.magnifyingglass")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)

                Spacer()

                Button {
                    isImporting = true
                } label: {
                    Label("选择归档", systemImage: "folder")
                        .font(.subheadline.weight(.semibold))
                }
                .disabled(isInspecting)

                Button {
                    inspectSyntheticFixture()
                } label: {
                    Label("模拟测试", systemImage: "testtube.2")
                        .font(.subheadline.weight(.semibold))
                }
                .disabled(isInspecting)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 9)
            .background(.ultraThinMaterial)

            content
        }
        .fileImporter(
            isPresented: $isImporting,
            allowedContentTypes: [.item],
            allowsMultipleSelection: false
        ) { result in
            switch result {
            case .success(let urls):
                guard let url = urls.first else { return }
                inspect(url)
            case .failure(let error):
                report = "文件选择失败\n\(error.localizedDescription)"
            }
        }
        .sheet(isPresented: Binding(
            get: { report != nil },
            set: { if !$0 { report = nil } }
        )) {
            NavigationStack {
                ScrollView {
                    Text(report ?? "")
                        .font(.system(.footnote, design: .monospaced))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(16)
                }
                .navigationTitle("RPF9 Header")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .navigationBarLeading) {
                        if let currentReport = report {
                            ShareLink(item: currentReport) {
                                Label("导出报告", systemImage: "square.and.arrow.up")
                            }
                        }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("完成") { report = nil }
                    }
                }
            }
            .presentationDetents([.medium, .large])
        }
    }

    private func inspectSyntheticFixture() {
        // Synthetic header values exercise the report/UI path only.
        // They are not derived from a real GTA VI archive.
        var bytes = [UInt8](repeating: 0, count: 64)
        bytes.replaceSubrange(0..<4, with: [0x39, 0x46, 0x50, 0x52])
        bytes.replaceSubrange(4..<8, with: UInt32(4096).littleEndianBytes)
        bytes.replaceSubrange(8..<12, with: UInt32(4032).littleEndianBytes)
        bytes.replaceSubrange(12..<16, with: UInt32(128).littleEndianBytes)
        bytes.replaceSubrange(0x18..<0x1C, with: UInt32(0x47A00).littleEndianBytes)

        let result = RPF9FileInspector.inspect(
            data: bytes,
            fileName: "[SYNTHETIC] Region Map UI Test",
            fileSize: 4096
        )
        report = result.formattedReport
    }

    private func inspect(_ url: URL) {
        isInspecting = true
        DispatchQueue.global(qos: .userInitiated).async {
            let resultText: String
            do {
                resultText = try RPF9FileInspector.inspect(url: url).formattedReport
            } catch {
                resultText = [
                    "File: \(url.lastPathComponent)",
                    "Read failed: \(error.localizedDescription)",
                    "",
                    "No archive data was modified."
                ].joined(separator: "\n")
            }

            DispatchQueue.main.async {
                report = resultText
                isInspecting = false
            }
        }
    }
}

private extension UInt32 {
    var littleEndianBytes: [UInt8] {
        withUnsafeBytes(of: littleEndian, Array.init)
    }
}
