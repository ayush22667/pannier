//! Runs a simulation against a service from the command line.
//!
//! Exits with status 1 if any order had two riders, any rider was overloaded, or the service
//! answered 5xx.
#![allow(clippy::print_stdout)]

use std::process::ExitCode;

use clap::Parser;
use pannier::simulator::{Args, BoxError, World, simulate};

async fn run(args: Args) -> Result<bool, BoxError> {
    println!(
        "{} riders, {} orders over {}s against {}",
        args.riders, args.orders, args.duration_secs, args.base_url
    );
    let outcome = simulate(World::new(args)?).await?;
    println!("{}", outcome.report);
    Ok(outcome.passed)
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Args::parse()).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            println!("simulation could not run: {error}");
            ExitCode::FAILURE
        }
    }
}
