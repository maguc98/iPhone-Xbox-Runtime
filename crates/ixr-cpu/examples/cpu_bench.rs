//! CLI entry point for the shared IXR CPU feasibility benchmark.
//!
//! Usage:
//!   cargo run --release -p ixr-cpu --example cpu_bench -- [seconds_per_sample]

fn main() {
    let seconds = std::env::args()
        .nth(1)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1)
        .clamp(1, 10);

    match ixr_cpu::benchmark::run_feasibility_benchmark(seconds) {
        Ok(report) => print!("{report}"),
        Err(error) => {
            eprintln!("CPU benchmark failed: {error}");
            std::process::exit(1);
        }
    }
}
