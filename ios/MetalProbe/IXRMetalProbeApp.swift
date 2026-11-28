import SwiftUI
import Metal
import MetalKit

@main
struct IXRMetalProbeApp: App {
    var body: some Scene {
        WindowGroup { ProbeView() }
    }
}

struct ProbeView: View {
    @State private var report = "Tap Run GPU Probe to test Metal."
    @State private var running = false

    var body: some View {
        VStack(spacing: 18) {
            Text("IXR Metal Probe")
                .font(.largeTitle.weight(.bold))
            Text("iOS hardware diagnostic • offscreen triangle")
                .font(.subheadline)
                .foregroundStyle(.secondary)
            ScrollView {
                Text(report)
                    .font(.system(.body, design: .monospaced))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding()
                    .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 16))
            }
            Button {
                runProbe()
            } label: {
                Label(running ? "Running…" : "Run GPU Probe", systemImage: "play.fill")
                    .frame(maxWidth: .infinity)
                    .padding()
            }
            .buttonStyle(.borderedProminent)
            .disabled(running)
        }
        .padding()
    }

    private func runProbe() {
        running = true
        report = "Initializing Metal…"
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Self.performProbe()
            DispatchQueue.main.async {
                report = result
                running = false
            }
        }
    }

    private static func performProbe() -> String {
        guard let device = MTLCreateSystemDefaultDevice() else {
            return "FAIL: Metal device unavailable."
        }
        guard let queue = device.makeCommandQueue() else {
            return "FAIL: command queue creation failed."
        }
        let size = 128
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: size, height: size, mipmapped: false
        )
        descriptor.usage = [.renderTarget]
        descriptor.storageMode = .shared
        guard let target = device.makeTexture(descriptor: descriptor) else {
            return "FAIL: offscreen target allocation failed."
        }

        let shader = """
        #include <metal_stdlib>
        using namespace metal;
        struct VOut { float4 position [[position]]; float4 color; };
        vertex VOut probeVertex(uint id [[vertex_id]]) {
            float2 p[3] = { float2(0.0, 0.8), float2(-0.8, -0.8), float2(0.8, -0.8) };
            float4 c[3] = { float4(1,0.15,0.1,1), float4(0.1,1,0.2,1), float4(0.2,0.3,1,1) };
            VOut o; o.position=float4(p[id],0,1); o.color=c[id]; return o;
        }
        fragment float4 probeFragment(VOut in [[stage_in]]) { return in.color; }
        """
        do {
            let library = try device.makeLibrary(source: shader, options: nil)
            guard let vertex = library.makeFunction(name: "probeVertex"),
                  let fragment = library.makeFunction(name: "probeFragment") else {
                return "FAIL: shader functions missing."
            }
            let pipelineDescriptor = MTLRenderPipelineDescriptor()
            pipelineDescriptor.vertexFunction = vertex
            pipelineDescriptor.fragmentFunction = fragment
            pipelineDescriptor.colorAttachments[0].pixelFormat = .bgra8Unorm
            let pipeline = try device.makeRenderPipelineState(descriptor: pipelineDescriptor)

            let pass = MTLRenderPassDescriptor()
            pass.colorAttachments[0].texture = target
            pass.colorAttachments[0].loadAction = .clear
            pass.colorAttachments[0].storeAction = .store
            pass.colorAttachments[0].clearColor = MTLClearColor(red: 0.035, green: 0.055, blue: 0.09, alpha: 1)

            guard let command = queue.makeCommandBuffer(),
                  let encoder = command.makeRenderCommandEncoder(descriptor: pass) else {
                return "FAIL: command/render encoder creation failed."
            }
            encoder.setRenderPipelineState(pipeline)
            encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
            encoder.endEncoding()
            command.commit()
            command.waitUntilCompleted()
            if command.status == .error {
                return "FAIL: GPU command failed: \(command.error?.localizedDescription ?? "unknown")"
            }

            var pixels = [UInt8](repeating: 0, count: size * size * 4)
            pixels.withUnsafeMutableBytes { buffer in
                guard let baseAddress = buffer.baseAddress else { return }
                target.getBytes(baseAddress, bytesPerRow: size * 4,
                               from: MTLRegionMake2D(0, 0, size, size), mipmapLevel: 0)
            }
            func pixel(_ x: Int, _ y: Int) -> [UInt8] {
                let i = (y * size + x) * 4
                return Array(pixels[i..<(i + 4)])
            }
            let corner = pixel(0, 0)
            let center = pixel(size / 2, size / 2)
            let success = corner != center
            return """
            \(success ? "PASS" : "FAIL"): Offscreen triangle pixel test
            GPU: \(device.name)
            Registry ID: \(device.registryID)
            Target: \(size)x\(size) BGRA8
            Corner BGRA: \(corner)
            Center BGRA: \(center)
            Command status: \(command.status.rawValue)
            """
        } catch {
            return "FAIL: Metal pipeline/shader error: \(error.localizedDescription)"
        }
    }
}
