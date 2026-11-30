//! First runnable host/device benchmark entry point for the IXR CPU interpreter.
//!
//! Usage: cargo run --release -p ixr-cpu --example cpu_bench -- [seconds]
//! This is a portable CLI harness. iOS integration/export is a follow-up.

use std::time::{Duration, Instant};
use ixr_cpu::{execute_x86_64, CpuState};

const PROGRAM: &[u8] = &[
    0xB8, 0x07, 0x00, 0x00, 0x00, // mov eax, 7
    0x83, 0xC0, 0x05,             // add eax, 5
    0x6B, 0xC0, 0x03,             // imul eax, eax, 3
    0x35, 0x5A, 0x00, 0x00, 0x00, // xor eax, 0x5A
    0xC3,                           // ret
];

const EXPECTED_RAX: u64 = 0x7E;
const GUEST_INSTRUCTIONS_PER_RUN: u64 = 5; // includes RET

fn run_once() -> u64 {
    let state = execute_x86_64(PROGRAM, CpuState::new(), 16)
        .expect("fixture execution failed");
    assert_eq!(state.rax(), EXPECTED_RAX, "golden correctness check failed");
    state.rax()
}

fn main() {
    let seconds = std::env::args()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(5)
        .clamp(1, 120);
    let duration = Duration::from_secs(seconds);

    // Correctness check before any timing.
    assert_eq!(run_once(), EXPECTED_RAX);

    // Warm up the interpreter before measuring.
    for _ in 0..10_000 {
        std::hint::black_box(run_once());
    }

    let start = Instant::now();
    let mut runs: u64 = 0;
    let mut checksum: u64 = 0;
    while start.elapsed() < duration {
        checksum = checksum.wrapping_add(std::hint::black_box(run_once()));
        runs += 1;
    }
    let elapsed = start.elapsed();
    let guest_instructions = runs.saturating_mul(GUEST_INSTRUCTIONS_PER_RUN);
    let ips = guest_instructions as f64 / elapsed.as_secs_f64();

    println!("fixture=integer_alu_v1");
    println!("device_or_host={}", std::env::consts::ARCH);
    println!("duration_seconds={:.3}", elapsed.as_secs_f64());
    println!("runs={runs}");
    println!("guest_instructions={guest_instructions}");
    println!("guest_instructions_per_second={ips:.0}");
    println!("checksum={checksum:#018x}");
    println!("golden_rax={EXPECTED_RAX:#018x}");
    println!("correctness=PASS");
}
