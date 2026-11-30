use std::ffi::OsString;
use std::io::{self, BufReader};

use bosn_core::cache_retention::CacheRetentionRequest;

pub const USAGE: &str = "bosn cache-retention plan (JSON inventory and policy on stdin)";

pub fn run(mut args: impl Iterator<Item = OsString>) {
    if !args.next().is_some_and(|verb| verb == "plan") || args.next().is_some() {
        eprintln!("usage: {USAGE}");
        std::process::exit(2);
    }
    if let Err(error) = plan() {
        eprintln!("cache retention: {error}");
        std::process::exit(1);
    }
}

fn plan() -> serde_json::Result<()> {
    let request: CacheRetentionRequest =
        serde_json::from_reader(BufReader::new(io::stdin().lock()))?;
    let plan = request.plan();
    for warning in &plan.warnings {
        eprintln!(
            "warning: cache retention {:?} retained {} bytes with a {} byte budget",
            warning.limit, warning.retained_bytes, warning.budget_bytes,
        );
    }
    serde_json::to_writer(io::stdout().lock(), &plan)?;
    println!();
    Ok(())
}
