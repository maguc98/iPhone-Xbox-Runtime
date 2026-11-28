# iOS Metal Probe Shell

This directory contains a standalone SwiftUI hardware diagnostic source. It
creates a Metal device and command queue, compiles an embedded self-authored
shader, renders a triangle into a shared BGRA8 offscreen target, waits for the
GPU command buffer, and reads corner/center pixels back to CPU memory.

**Important:** this Swift probe tests iOS Metal hardware and API behavior. It is
not yet bridged to the Rust IXR MetalBackend, so it does not validate Rust
resource allocation or Rust shader code. It is intended as a hardware smoke test
while a Rust-to-Swift bridge and app packaging are planned.

The source is in `ios/MetalProbe/IXRMetalProbeApp.swift`. To make it runnable,
an Xcode project and device signing setup are still required. The repository
currently does not contain a Mac-side project or signing configuration.
