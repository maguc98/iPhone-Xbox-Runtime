//! Deterministic CPU feasibility workloads shared by the CLI and iOS C ABI.
//!
//! The first pass creates a fresh bounded guest CPU state for each invocation,
//! measuring end-to-end throughput including setup/allocation. The second pass
//! reuses one state per fixture and resets only the required guest inputs,
//! isolating steady-state interpreter execution from repeated state creation.

use std::fmt::Write as _;
use std::hint::black_box;
use std::time::{Duration, Instant};

use iced_x86::Register;

use crate::{CpuError, CpuState, execute_x86_64, execute_x86_64_in_place};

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

fn new_state() -> Result<CpuState, String> {
    CpuState::try_new()
        .map_err(|error| format!("could not allocate bounded guest CPU state: {error}"))
}

fn run_alu() -> Result<u64, String> {
    execute_x86_64(ALU_PROGRAM, new_state()?, 20_000)
        .map(|state| state.rax())
        .map_err(|error| format!("integer ALU fixture failed: {error}"))
}

fn run_branch() -> Result<u64, String> {
    execute_x86_64(BRANCH_PROGRAM, new_state()?, 20_000)
        .map(|state| state.rax())
        .map_err(|error| format!("branch fixture failed: {error}"))
}

fn run_memory() -> Result<u64, String> {
    let mut state = new_state()?;
    if !state.set_register(Register::RBX, 0x1000) {
        return Err("guest-memory fixture could not initialize RBX".into());
    }
    let result = execute_x86_64(MEMORY_PROGRAM, state, 25_000)
        .map_err(|error| format!("guest-memory fixture failed: {error}"))?;
    result
        .register(Register::RDX)
        .ok_or_else(|| "RDX unavailable after memory fixture".into())
}

fn run_stack_call() -> Result<u64, String> {
    execute_x86_64(CALL_PROGRAM, new_state()?, 6_000)
        .map(|state| state.rax())
        .map_err(|error| format!("stack/call fixture failed: {error}"))
}

fn run_sse2() -> Result<u64, String> {
    let mut state = new_state()?;
    if !state.set_xmm_register(Register::XMM0, [0xAA; 16])
        || !state.set_xmm_register(Register::XMM1, [0x55; 16])
    {
        return Err("SSE2 fixture could not initialize XMM registers".into());
    }
    let result = execute_x86_64(SSE2_PROGRAM, state, 15_000)
        .map_err(|error| format!("SSE2 fixture failed: {error}"))?;
    let bytes = result
        .xmm_register(Register::XMM0)
        .ok_or_else(|| "XMM0 unavailable after SSE2 fixture".to_string())?;
    let lane: [u8; 8] = bytes[..8]
        .try_into()
        .map_err(|_| "invalid XMM lane width".to_string())?;
    Ok(u64::from_le_bytes(lane))
}

fn run_mixed() -> Result<u64, String> {
    let mut state = new_state()?;
    if !state.set_register(Register::RBX, 0x1800) {
        return Err("mixed fixture could not initialize RBX".into());
    }
    let result = execute_x86_64(MIXED_PROGRAM, state, 7_000)
        .map_err(|error| format!("mixed fixture failed: {error}"))?;
    result
        .register(Register::RDX)
        .ok_or_else(|| "RDX unavailable after mixed fixture".into())
}

// Reuse one guest state to isolate interpreter execution from per-invocation
// state allocation. Each fixture resets only the architectural inputs it needs.
fn run_alu_reused(state: &mut CpuState) -> Result<u64, String> {
    state.rip = 0;
    execute_x86_64_in_place(ALU_PROGRAM, state, 20_000)
        .map_err(|error| format!("reused integer ALU fixture failed: {error}"))?;
    Ok(state.rax())
}

fn run_branch_reused(state: &mut CpuState) -> Result<u64, String> {
    state.rip = 0;
    execute_x86_64_in_place(BRANCH_PROGRAM, state, 20_000)
        .map_err(|error| format!("reused branch fixture failed: {error}"))?;
    Ok(state.rax())
}

fn run_memory_reused(state: &mut CpuState) -> Result<u64, String> {
    state.rip = 0;
    execute_x86_64_in_place(MEMORY_PROGRAM, state, 25_000)
        .map_err(|error| format!("reused guest-memory fixture failed: {error}"))?;
    state
        .register(Register::RDX)
        .ok_or_else(|| "RDX unavailable after reused memory fixture".into())
}

fn run_stack_call_reused(state: &mut CpuState) -> Result<u64, String> {
    state.rip = 0;
    state.set_register(Register::RAX, 0);
    execute_x86_64_in_place(CALL_PROGRAM, state, 6_000)
        .map_err(|error| format!("reused stack/call fixture failed: {error}"))?;
    Ok(state.rax())
}

fn run_sse2_reused(state: &mut CpuState) -> Result<u64, String> {
    state.rip = 0;
    if !state.set_xmm_register(Register::XMM0, [0xAA; 16])
        || !state.set_xmm_register(Register::XMM1, [0x55; 16])
    {
        return Err("reused SSE2 fixture could not initialize XMM registers".into());
    }
    execute_x86_64_in_place(SSE2_PROGRAM, state, 15_000)
        .map_err(|error| format!("reused SSE2 fixture failed: {error}"))?;
    let bytes = state
        .xmm_register(Register::XMM0)
        .ok_or_else(|| "XMM0 unavailable after reused SSE2 fixture".to_string())?;
    let lane: [u8; 8] = bytes[..8]
        .try_into()
        .map_err(|_| "invalid XMM lane width".to_string())?;
    Ok(u64::from_le_bytes(lane))
}

fn run_mixed_reused(state: &mut CpuState) -> Result<u64, String> {
    state.rip = 0;
    execute_x86_64_in_place(MIXED_PROGRAM, state, 7_000)
        .map_err(|error| format!("reused mixed fixture failed: {error}"))?;
    state
        .register(Register::RDX)
        .ok_or_else(|| "RDX unavailable after reused mixed fixture".into())
}

fn verify_unsupported_instruction() -> Result<(), String> {
    // VADDPS ymm0, ymm0, ymm1: AVX is intentionally outside this interpreter's
    // current subset and must produce a structured unsupported-instruction error.
    let avx_program = [0xC5, 0xFC, 0x58, 0xC1, 0xC3];
    match execute_x86_64(&avx_program, new_state()?, 8) {
        Err(CpuError::UnsupportedInstruction { .. }) => Ok(()),
        Err(error) => Err(format!("AVX probe returned an unexpected error: {error}")),
        Ok(_) => Err("AVX probe unexpectedly executed instead of reporting unsupported".into()),
    }
}

fn validate_fixture(
    output: &mut String,
    name: &str,
    expected: u64,
    actual: Result<u64, String>,
) -> Result<(), String> {
    let actual = actual?;
    if actual != expected {
        return Err(format!(
            "{name} golden-result mismatch: expected={expected:#018x}, actual={actual:#018x}"
        ));
    }
    writeln!(
        output,
        "preflight fixture={name} result={actual:#018x} correctness=PASS"
    )
    .map_err(|_| "could not format benchmark preflight output".to_string())
}

fn benchmark<F>(
    output: &mut String,
    name: &str,
    guest_instructions_per_run: u64,
    expected: u64,
    sample_duration: Duration,
    scope: &str,
    mut run_once: F,
) -> Result<(), String>
where
    F: FnMut() -> Result<u64, String>,
{
    // Golden correctness is checked before warm-up and before timing.
    let actual = run_once()?;
    if actual != expected {
        return Err(format!(
            "{name} golden-result mismatch: expected={expected:#018x}, actual={actual:#018x}"
        ));
    }

    for _ in 0..100 {
        black_box(run_once()?);
    }

    let mut rates = Vec::with_capacity(5);
    let mut last_checksum = 0_u64;
    let mut total_runs = 0_u64;

    for sample in 1..=5 {
        let start = Instant::now();
        let mut runs = 0_u64;
        let mut checksum = 0_u64;

        while start.elapsed() < sample_duration {
            checksum = checksum.wrapping_add(black_box(run_once()?));
            runs = runs.saturating_add(1);
        }

        let elapsed = start.elapsed();
        let guest_instructions = runs.saturating_mul(guest_instructions_per_run);
        let rate = guest_instructions as f64 / elapsed.as_secs_f64();

        writeln!(
            output,
            "sample scope={scope} fixture={name} index={sample} runs={runs} guest_instructions={guest_instructions} elapsed_seconds={:.4} guest_instructions_per_second={rate:.0} checksum={checksum:#018x}",
            elapsed.as_secs_f64()
        )
        .map_err(|_| "could not format benchmark sample output".to_string())?;

        rates.push(rate);
        total_runs = total_runs.saturating_add(runs);
        last_checksum = checksum;
    }

    rates.sort_by(f64::total_cmp);
    let median = rates[2];
    let minimum = rates[0];
    let maximum = rates[4];

    writeln!(
        output,
        "summary scope={scope} fixture={name} samples=5 total_runs={total_runs} median_guest_instructions_per_second={median:.0} min_guest_instructions_per_second={minimum:.0} max_guest_instructions_per_second={maximum:.0} final_sample_checksum={last_checksum:#018x} correctness=PASS"
    )
    .map_err(|_| "could not format benchmark summary output".to_string())
}

/// Runs all six deterministic CPU feasibility workloads and returns a text report.
///
/// `sample_seconds` is the duration of each timed sample per fixture and scope;
/// accepted values are 1 through 10. A full run performs 60 timed samples:
/// six fixtures × five samples × two execution scopes.
pub fn run_feasibility_benchmark(sample_seconds: u64) -> Result<String, String> {
    if !(1..=10).contains(&sample_seconds) {
        return Err("sample_seconds must be in 1..=10".into());
    }

    let sample_duration = Duration::from_secs(sample_seconds);
    let mut output = String::new();

    writeln!(output, "benchmark=ixr_cpu_feasibility_v4")
        .map_err(|_| "could not format benchmark header".to_string())?;
    writeln!(output, "host_os={}", std::env::consts::OS)
        .map_err(|_| "could not format benchmark header".to_string())?;
    writeln!(output, "host_arch={}", std::env::consts::ARCH)
        .map_err(|_| "could not format benchmark header".to_string())?;
    writeln!(output, "sample_seconds={sample_seconds}")
        .map_err(|_| "could not format benchmark header".to_string())?;
    writeln!(output, "samples_per_fixture=5")
        .map_err(|_| "could not format benchmark header".to_string())?;
    writeln!(
        output,
        "measurement_scopes=fresh_state_end_to_end,persistent_state_execute_only"
    )
    .map_err(|_| "could not format benchmark header".to_string())?;

    validate_fixture(&mut output, "integer_alu", 836_165_632, run_alu())?;
    validate_fixture(&mut output, "branch_loop_4096", 4096, run_branch())?;
    validate_fixture(&mut output, "guest_memory_4096", 4096, run_memory())?;
    validate_fixture(&mut output, "stack_call_1024", 1024, run_stack_call())?;
    validate_fixture(&mut output, "sse2_pxor_4095", u64::MAX, run_sse2())?;
    validate_fixture(
        &mut output,
        "mixed_alu_branch_memory_1024",
        524_800,
        run_mixed(),
    )?;
    verify_unsupported_instruction()?;
    writeln!(output, "preflight=PASS")
        .map_err(|_| "could not format benchmark preflight output".to_string())?;

    benchmark(
        &mut output,
        "integer_alu",
        16_387,
        836_165_632,
        sample_duration,
        "fresh_state_end_to_end",
        run_alu,
    )?;
    benchmark(
        &mut output,
        "branch_loop_4096",
        12_291,
        4096,
        sample_duration,
        "fresh_state_end_to_end",
        run_branch,
    )?;
    benchmark(
        &mut output,
        "guest_memory_4096",
        20_483,
        4096,
        sample_duration,
        "fresh_state_end_to_end",
        run_memory,
    )?;
    benchmark(
        &mut output,
        "stack_call_1024",
        5_122,
        1024,
        sample_duration,
        "fresh_state_end_to_end",
        run_stack_call,
    )?;
    benchmark(
        &mut output,
        "sse2_pxor_4095",
        12_287,
        u64::MAX,
        sample_duration,
        "fresh_state_end_to_end",
        run_sse2,
    )?;
    benchmark(
        &mut output,
        "mixed_alu_branch_memory_1024",
        5_123,
        524_800,
        sample_duration,
        "fresh_state_end_to_end",
        run_mixed,
    )?;

    // Second pass: retain the guest CPU state across invocations. Comparing
    // these rates with fresh_state_end_to_end quantifies setup/allocation cost.
    let mut reused_alu_state = new_state()?;
    benchmark(
        &mut output,
        "integer_alu",
        16_387,
        836_165_632,
        sample_duration,
        "persistent_state_execute_only",
        || run_alu_reused(&mut reused_alu_state),
    )?;

    let mut reused_branch_state = new_state()?;
    benchmark(
        &mut output,
        "branch_loop_4096",
        12_291,
        4096,
        sample_duration,
        "persistent_state_execute_only",
        || run_branch_reused(&mut reused_branch_state),
    )?;

    let mut reused_memory_state = new_state()?;
    if !reused_memory_state.set_register(Register::RBX, 0x1000) {
        return Err("reused guest-memory fixture could not initialize RBX".into());
    }
    benchmark(
        &mut output,
        "guest_memory_4096",
        20_483,
        4096,
        sample_duration,
        "persistent_state_execute_only",
        || run_memory_reused(&mut reused_memory_state),
    )?;

    let mut reused_call_state = new_state()?;
    benchmark(
        &mut output,
        "stack_call_1024",
        5_122,
        1024,
        sample_duration,
        "persistent_state_execute_only",
        || run_stack_call_reused(&mut reused_call_state),
    )?;

    let mut reused_sse2_state = new_state()?;
    benchmark(
        &mut output,
        "sse2_pxor_4095",
        12_287,
        u64::MAX,
        sample_duration,
        "persistent_state_execute_only",
        || run_sse2_reused(&mut reused_sse2_state),
    )?;

    let mut reused_mixed_state = new_state()?;
    if !reused_mixed_state.set_register(Register::RBX, 0x1800) {
        return Err("reused mixed fixture could not initialize RBX".into());
    }
    benchmark(
        &mut output,
        "mixed_alu_branch_memory_1024",
        5_123,
        524_800,
        sample_duration,
        "persistent_state_execute_only",
        || run_mixed_reused(&mut reused_mixed_state),
    )?;

    writeln!(
        output,
        "unsupported_probe fixture=avx_vaddps expected=UnsupportedInstruction result=PASS"
    )
    .map_err(|_| "could not format unsupported-instruction result".to_string())?;

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_workloads_remain_deterministic_across_repeated_runs() {
        let mut alu_state = new_state().unwrap();
        let mut branch_state = new_state().unwrap();

        let mut memory_state = new_state().unwrap();
        assert!(memory_state.set_register(Register::RBX, 0x1000));

        let mut call_state = new_state().unwrap();

        let mut sse2_state = new_state().unwrap();

        let mut mixed_state = new_state().unwrap();
        assert!(mixed_state.set_register(Register::RBX, 0x1800));

        for _ in 0..3 {
            assert_eq!(run_alu_reused(&mut alu_state).unwrap(), 836_165_632);
            assert_eq!(run_branch_reused(&mut branch_state).unwrap(), 4096);
            assert_eq!(run_memory_reused(&mut memory_state).unwrap(), 4096);
            assert_eq!(run_stack_call_reused(&mut call_state).unwrap(), 1024);
            assert_eq!(run_sse2_reused(&mut sse2_state).unwrap(), u64::MAX);
            assert_eq!(run_mixed_reused(&mut mixed_state).unwrap(), 524_800);
        }
    }
}
