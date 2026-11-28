# Development Notes

## Current state

This is the initial research scaffold. It is not a working game runtime.

## First technical tasks

1. Review the latest VIctory source and record the exact upstream commit.
2. Perform the iOS compatibility audit.
3. Validate the Rust toolchain target and build constraints through CI.
4. Keep each subsystem independently testable.
5. Use self-authored fixtures and test programs.

## iOS build reality

A native iOS device build normally requires Apple's platform SDK/toolchain and code signing. If local development is iPhone-only, investigate a macOS CI runner for reproducible builds; do not assume a successful generic Rust build proves an iOS device build.
