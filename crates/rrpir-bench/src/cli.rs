//! [`CommonArgs`] — the flags every timed bench binary in this crate
//! flattens into its own CLI, and [`run_stub`] — the shared body for a
//! bench target whose measurement code has not landed yet.

use clap::{Args, Parser};

/// Flags common to every bench binary in this crate: which paper config to
/// run, the LWE dimension override, and the warm-up/repeat/seed knobs the
/// timing discipline needs (see `crate::measure`).
#[derive(Args, Debug, Clone)]
pub struct CommonArgs {
    /// Paper config name (see `crate::configs::PAPER_CONFIGS`).
    #[arg(long)]
    pub config: String,

    /// Override the scheme's default LWE dimension `n` (default: the
    /// config's own scheme default).
    #[arg(long)]
    pub lwe_dim: Option<u32>,

    /// Timed repetitions, after warm-up.
    #[arg(long, default_value_t = 10)]
    pub reps: u32,

    /// Warm-up iterations, run and discarded before timing starts.
    #[arg(long, default_value_t = 2)]
    pub warmup: u32,

    /// Seed for this run's synthetic workload (records, change sets).
    #[arg(long, default_value_t = 0)]
    pub seed: u64,

    /// Accepted and ignored: `cargo bench` appends `--bench` to a
    /// `harness = false` target's argv unconditionally, whether or not the
    /// target asked for it (every bench binary in this crate is declared
    /// `harness = false` and run only through `cargo bench`, so every one
    /// needs to swallow this flag rather than reject it as unknown).
    #[arg(long, hide = true)]
    pub bench: bool,
}

/// The CLI of a bench target whose measurement code has not landed yet:
/// same flags as every other bench (so a script can call it uniformly), but
/// nothing is measured.
#[derive(Parser, Debug)]
struct StubCli {
    #[command(flatten)]
    common: CommonArgs,
}

/// Shared body for a bench target whose measurement code has not landed
/// yet: parse [`CommonArgs`] (so `--help` and flag errors behave like every
/// other bench binary) and print the standard notice.
pub fn run_stub(bench_name: &str) {
    let cli = StubCli::parse();
    println!(
        "{bench_name}: not implemented yet (config={})",
        cli.common.config
    );
}
