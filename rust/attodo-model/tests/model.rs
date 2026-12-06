//! Model checking runs. The quick ones run with `cargo test`; the long ones
//! (minutes, over a million states) with `cargo test --release -- --ignored`.

use attodo_model::{deletion, departure, faults, flaky_departure, racing_devices, recovers, SyncModel};
use stateright::{Checker, Model};

fn check(model: SyncModel) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let checker = model.checker().threads(threads).spawn_dfs().join();
    if let Some(path) = checker.discovery("recovers") {
        let actions = path.clone().into_actions();
        let why = recovers(checker.model(), path.last_state()).unwrap_err();
        panic!("recovery fails after {actions:?}: {why}");
    }
    checker.assert_properties();
    eprintln!("{} unique states", checker.unique_state_count());
}

#[test]
fn racing_devices_recover() {
    check(racing_devices(true));
}

/// Draft 0's outbox (SPEC §5.4) forgets a change once the server confirms it. The
/// checker finds the lost update.
#[test]
fn spec_outbox_loses_an_update() {
    let model = racing_devices(false);
    let checker = model.checker().spawn_dfs().join();
    let path = checker.assert_any_discovery("recovers");
    let why = recovers(checker.model(), path.last_state()).unwrap_err();
    assert!(why.contains("was lost"), "{why}");
}

#[test]
#[ignore = "about 1.4 million states"]
fn faults_recover() {
    check(faults());
}

#[test]
#[ignore = "about 300,000 states"]
fn deletion_recovers() {
    check(deletion());
}

#[test]
#[ignore = "about 1.3 million states"]
fn departure_recovers() {
    check(departure(false));
}

#[test]
#[ignore = "about 1.3 million states"]
fn departure_recovers_with_full_listings() {
    check(departure(true));
}

/// One-entry pages, an outage that can cut a listing short, and a repo that
/// stops being served for a while, around a departure.
#[test]
#[ignore = "about 15 million states; run in release"]
fn flaky_departure_recovers() {
    check(flaky_departure());
}
