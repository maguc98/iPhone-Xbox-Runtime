//! Multi-workload benchmark harness for the bounded IXR x86-64 interpreter.
//!
//! Usage:
//!   cargo run --release -p ixr-cpu --example cpu_bench -- [seconds_per_sample]
//!
//! Each timed invocation creates a fresh bounded guest CPU state. The longer
//! in-guest loops reduce, but do not remove, state-allocation overhead from the
//! reported end-to-end invocation rate.

use std::hint::black_box;
use std::time::{Duration, Instant};

use iced_x86::Register;
use ixr_cpu::{CpuError, CpuState, execute_x86_64};

const ALU_PROGRAM: &[u8] = &[
    0xB9, 0x00, 0x10, 0x00, 0x00, // mov ecx, 4096
    0x31, 0xC0, // xor eax, eax
    0x83, 0xC0, 0x01, // loop: add eax, 1
    0x6B, 0xC0, 0x03, // imul eax, eax, 3
    0xFF, 0xC9, // dec ecx
    0x75, 0xF6, // jne loop
    0xC3, // ret
];

const BRANCH_PROGRAM: &[u8] = &[
    0xB9, 0x00, 0x10, 0x00, 0x00, // mov ecx, 4096
    0x31, 0xC0, // xor eax, eax
    0x83, 0xC0, 0x01, // loop: add eax, 1
    0xFF, 0xC9, // dec ecx
    0x75, 0xF9, // jne loop
    0xC3, // ret
];

const MEMORY_PROGRAM: &[u8] = &[
    0xB9, 0x00, 0x10, 0x00, 0x00, // mov ecx, 4096
    0x31, 0xC0, // xor eax, eax
    0x83, 0xC0, 0x01, // loop: add eax, 1
    0x89, 0x03, // mov [rbx], eax
    0x8B, 0x13, // mov edx, [rbx]
    0xFF, 0xC9, // dec ecx
    0x75, 0xF5, // jne loop
    0xC3, // ret
];

const CALL_PROGRAM: &[u8] = &[
    0xB9, 0x00, 0x04, 0x00, 0x00, // mov ecx, 1024
    0xE8, 0x05, 0x00, 0x00, 0x00, // loop: call subroutine
    0xFF, 0xC9, // dec ecx
    0x75, 0xF7, // jne loop
    0xC3, // caller returns
    0x48, 0x83, 0xC0, 0x01, // subroutine: add rax, 1
    0xC3, // return to caller
];

const SSE2_PROGRAM: &[u8] = &[
    0xB9, 0xFF, 0x0F, 0x00, 0x00, // mov ecx, 4095
    0x66, 0x0F, 0xEF, 0xC1, // loop: pxor xmm0, xmm1
    0xFF, 0xC9, // dec ecx
    0x75, 0xF8, // jne loop
    0xC3, // ret
];

const MIXED_PROGRAM: &[u8] = &[
    0xB9, 0x00, 0x04, 0x00, 0x00, // mov ecx, 1024
    0x31, 0xC0, // xor eax, eax
    0x01, 0xC8, // loop: add eax, ecx
    0x89, 0x03, // mov [rbx], eax
    0x8B, 0x13, // mov edx, [rbx]
    0xFF, 0xC9, // dec ecx
    0x75, 0xF6, // jne loop
    0xC3, // ret
];

fn new_state() -> CpuState {
    CpuState::try_new().expect("could not allocate bounded guest CPU state")
}

fn run_alu() -> u64 {
    execute_x86_64(ALU_PROGRAM, new_state(), 20_000)
        .expect("integer ALU fixture failed")
        .rax()
}

fn run_branch() -> u64 {
    execute_x86_64(BRANCH_PROGRAM, new_state(), 20_000)
        .expect("branch fixture failed")
        .rax()
}

fn run_memory() -> u64 {
    let mut state = new_state();
    assert!(state.set_register(Register::RBX, 0x1000));
    let result =
        execute_x86_64(MEMORY_PROGRAM, state, 25_000).expect("guest memory fixture failed");
    result.register(Register::RDX).expect("RDX unavailable")
}

fn run_stack_call() -> u64 {
    execute_x86_64(CALL_PROGRAM, new_state(), 6_000)
        .expect("stack/call fixture failed")
        .rax()
}

fn run_sse2() -> u64 {
    let mut state = new_state();
    assert!(state.set_xmm_register(Register::XMM0, [0xAA; 16]));
    assert!(state.set_xmm_register(Register::XMM1, [0x55; 16]));
    let result = execute_x86_64(SSE2_PROGRAM, state, 15_000).expect("SSE2 fixture failed");
    let bytes = result
        .xmm_register(Register::XMM0)
        .expect("XMM0 unavailable");
    u64::from_le_bytes(bytes[..8].try_into().expect("invalid XMM lane width"))
}

fn run_mixed() -> u64 {
    let mut state = new_state();
    assert!(state.set_register(Register::RBX, 0x1800));
    let result = execute_x86_64(MIXED_PROGRAM, state, 7_000).expect("mixed fixture failed");
    result.register(Register::RDX).expect("RDX unavailable")
}

fn verify_unsupported_instruction() -> bool {
    // VADDPS ymm0, ymm0, ymm1: AVX is intentionally outside this interpreter's
    // current subset and must produce a structured unsupported-instruction error.
    let avx_program = [0xC5, 0xFC, 0x58, 0xC1, 0xC3];
    matches!(
        execute_x86_64(&avx_program, new_state(), 8),
        Err(CpuError::UnsupportedInstruction { .. })
    )
}

fn benchmark<F>(
    name: &str,
    guest_instructions_per_run: u64,
    expected: u64,
    sample_duration: Duration,
    mut run_once: F,
) where
    F: FnMut() -> u64,
{
    // Golden correctness is checked before warm-up and before timing.
    let actual = run_once();
    assert_eq!(actual, expected, "{name}: golden result mismatch");

    for _ in 0..100 {
        black_box(run_once());
    }

    let mut rates = Vec::with_capacity(5);
    let mut last_checksum = 0_u64;
    let mut total_runs = 0_u64;

    for sample in 1..=5 {
        let start = Instant::now();
        let mut runs = 0_u64;
        let mut checksum = 0_u64;

        while start.elapsed() < sample_duration {
            checksum = checksum.wrapping_add(black_box(run_once()));
            runs = runs.saturating_add(1);
        }

        let elapsed = start.elapsed();
        let guest_instructions = runs.saturating_mul(guest_instructions_per_run);
        let rate = guest_instructions as f64 / elapsed.as_secs_f64();

        println!(
            "sample fixture={name} index={sample} runs={runs} guest_instructions={guest_instructions} elapsed_seconds={:.4} guest_instructions_per_second={rate:.0} checksum={checksum:#018x}",
            elapsed.as_secs_f64()
        );

        rates.push(rate);
        total_runs = total_runs.saturating_add(runs);
        last_checksum = checksum;
    }

    rates.sort_by(f64::total_cmp);
    let median = rates[2];
    let minimum = rates[0];
    let maximum = rates[4];

    println!(
        "summary fixture={name} samples=5 total_runs={total_runs} median_guest_instructions_per_second={median:.0} min_guest_instructions_per_second={minimum:.0} max_guest_instructions_per_second={maximum:.0} final_sample_checksum={last_checksum:#018x} correctness=PASS"
    );
}

fn validate_all_fixtures() {
    assert_eq!(run_alu(), 836_165_632, "integer ALU golden result");
    assert_eq!(run_branch(), 4096, "branch-loop golden result");
    assert_eq!(run_memory(), 4096, "guest-memory golden result");
    assert_eq!(run_stack_call(), 1024, "stack/call golden result");
    assert_eq!(run_sse2(), u64::MAX, "SSE2 golden result");
    assert_eq!(run_mixed(), 524_800, "mixed-workload golden result");
    assert!(
        verify_unsupported_instruction(),
        "AVX probe must fail explicitly as unsupported"
    );
}

fn main() {
    let seconds = std::env::args()
        .nth(1)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1)
        .clamp(1, 10);
    let sample_duration = Duration::from_secs(seconds);

    println!("benchmark=ixr_cpu_feasibility_v3");
    println!("host_os={}", std::env::consts::OS);
    println!("host_arch={}", std::env::consts::ARCH);
    println!("sample_seconds={seconds}");
    println!("samples_per_fixture=5");
    println!("measurement_scope=end_to_end_including_guest_state_creation");

    // Validate every fixture and the unsupported-opcode behavior before any timing.
    validate_all_fixtures();
    println!("preflight=PASS");

    benchmark("integer_alu", 16_387, 836_165_632, sample_duration, run_alu);
    benchmark(
        "branch_loop_4096",
        12_291,
        4096,
        sample_duration,
        run_branch,
    );
    benchmark(
        "guest_memory_4096",
        20_483,
        4096,
        sample_duration,
        run_memory,
    );
    benchmark(
        "stack_call_1024",
        5_122,
        1024,
        sample_duration,
        run_stack_call,
    );
    benchmark(
        "sse2_pxor_4095",
        12_287,
        u64::MAX,
        sample_duration,
        run_sse2,
    );
    benchmark(
        "mixed_alu_branch_memory_1024",
        5_123,
        524_800,
        sample_duration,
        run_mixed,
    );

    println!("unsupported_probe fixture=avx_vaddps expected=UnsupportedInstruction result=PASS");
}
