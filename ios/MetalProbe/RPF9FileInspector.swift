import SwiftUI
import UniformTypeIdentifiers

/// Adds a read-only file picker for inspecting the fixed RPF9 header.
/// It reads at most 64 bytes from the selected file; no archive payload is copied.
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
                    ToolbarItem(placement: .confirmationAction) {
                        Button("完成") { report = nil }
                    }
                }
            }
            .presentationDetents([.medium, .large])
        }
    }

    private func inspect(_ url: URL) {
        isInspecting = true

        DispatchQueue.global(qos: .userInitiated).async {
            let hasScopedAccess = url.startAccessingSecurityScopedResource()
            defer {
                if hasScopedAccess {
                    url.stopAccessingSecurityScopedResource()
                }
            }

            let resultText: String
            do {
                let attributes = try FileManager.default.attributesOfItem(atPath: url.path)
                let fileSize = (attributes[.size] as? NSNumber)?.uint64Value ?? 0

                let file = try FileHandle(forReadingFrom: url)
                defer { try? file.close() }
                let data = try file.read(upToCount: 64) ?? Data()

                // Keep a non-null pointer even for an empty file; the explicit
                // length remains zero so Rust returns the truncated-input code.
                var input = Array(data)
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

                let rustMessage = String(cString: message)
                let rawBytes = data.prefix(64).map { String(format: "%02X", $0) }
                let rawPreview = rawBytes.enumerated().map { index, byte in
                    index == 0 ? byte : ((index % 16 == 0) ? "\n\(byte)" : byte)
                }.joined(separator: " ")

                let fullHeader = stride(from: 0, to: rawHeader.count, by: 16).map { offset in
                    let end = min(offset + 16, rawHeader.count)
                    let bytes = rawHeader[offset..<end].map { String(format: "%02X", $0) }
                    return String(format: "%04X: %@", offset, bytes.joined(separator: " "))
                }.joined(separator: "\n")

                resultText = [
                    "File: \(url.lastPathComponent)",
                    "File size: \(fileSize) bytes",
                    "Header bytes read: \(data.count)/64",
                    "Inspector status: \(status)",
                    rustMessage,
                    status == 0 ? "Validated raw 64-byte header:\n\(fullHeader)"
                                : "Available leading bytes:\n\(rawPreview.isEmpty ? "(empty file)" : rawPreview)",
                    "",
                    "Scope: magic + fixed header length only.",
                    "TOC parsing / field interpretation: NOT IMPLEMENTED.",
                    "Archive payload: NOT READ."
                ].joined(separator: "\n")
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
