//! `cargo run --release -p attodo-model -- <scenario> [explore | simulate N]`
//!
//! Scenarios: `race`, `spec-race` (draft 0's outbox, SPEC §5.4), `faults`,
//! `departure`, `departure-full` (full writer listings), `deletion`,
//! `everything` (for `simulate`). With `explore`, serves Stateright's
//! explorer on localhost:3000 instead of checking. With `simulate N`, walks
//! random paths until N states have been checked (`SEED` picks the paths).

use attodo_model::{deletion, departure, everything, faults, racing_devices, recovers, SyncModel};
use stateright::report::WriteReporter;
use stateright::UniformChooser;
use stateright::{Checker, Model};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let model: SyncModel = match args.get(1).map(String::as_str) {
        Some("race") => racing_devices(true),
        Some("spec-race") => racing_devices(false),
        Some("faults") => faults(),
        Some("departure") => departure(false),
        Some("departure-full") => departure(true),
        Some("deletion") => deletion(),
        Some("everything") => everything(),
        _ => {
            eprintln!("usage: attodo-model race|spec-race|faults|departure|departure-full|deletion|everything [explore|simulate STATES]");
            std::process::exit(2);
        }
    };
    let mut out = std::io::stdout();
    match args.get(2).map(String::as_str) {
        Some("explore") => {
            model.checker().threads(num_threads()).serve("localhost:3000");
        }
        Some("simulate") => {
            let states: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1_000_000);
            let seed: u64 = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
            let checker = model
                .checker()
                .threads(num_threads())
                .target_state_count(states)
                .spawn_simulation(seed, UniformChooser)
                .join_and_report(&mut WriteReporter::new(&mut out));
            summarize(&checker);
        }
        _ => {
            let checker = model.checker().threads(num_threads()).spawn_dfs().join_and_report(&mut WriteReporter::new(&mut out));
            summarize(&checker);
        }
    }
}

fn summarize(checker: &impl Checker<SyncModel>) {
    println!("unique states: {}", checker.unique_state_count());
    for p in checker.model().properties() {
        match checker.discovery(p.name) {
            Some(path) => {
                let why = if p.name == "recovers" { recovers(checker.model(), path.last_state()).err() } else { None };
                println!("{}: discovered", p.name);
                for a in path.into_actions() {
                    println!("  {a:?}");
                }
                if let Some(why) = why {
                    println!("  => {why}");
                }
            }
            None => println!("{}: none", p.name),
        }
    }
}

fn num_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}
