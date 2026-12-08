# attodo-sync

The sync engine for [attodo](https://tangled.org/orta.io/todos.at), an open spec for to-do apps on [atproto](https://atproto.com). To-dos live in permissioned spaces: a private one per account, and shared ones that belong to an Atmosphere Group. Every member writes only to their own repo, and apps merge everyone's copies field by field.

This crate is the one engine every attodo app uses: natively from Rust, and from JavaScript through the npm package [`attodo-sync`](https://www.npmjs.com/package/attodo-sync), which is this crate compiled to WebAssembly. It covers:

- merging (SPEC §5): overlays with per-register clocks, the user's high-water copies, tombstones, adopting a departed member's edits;
- syncing (§8): pulling every writer's op log and verifying it against their repo's commit, flushing the user's changes, rate limits, refused writes, lost access;
- the lists (§6): Inbox, Today, Upcoming, Anytime, Someday, Logbook and Trash, with each user's private plans;
- to-dos as apps use them (`todos`): adding, completing, scheduling, ordering, trashing;
- repeating to-dos (§7), and moving things between spaces (§5.6);
- saving a device between runs (`persist`).

It does no I/O. Hosts are reached through the `Transport` trait, which an app implements over its atproto client (routing, OAuth, space credentials). `sim` implements it in memory, as the reference PDS behaves.

```rust
use attodo_sync::device::Device;
use attodo_sync::replica::SpaceKind;
use attodo_sync::sim::SimNetwork;
use attodo_sync::syntax::{LocalDate, SpaceRef};
use attodo_sync::todos::{new_id, When};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let me = "did:plc:alice";
    let personal = SpaceRef::new(me, "at.todos.personalSpace", "self").unwrap();
    let today = LocalDate::new(2026, 12, 6).unwrap();
    let now = 1_765_000_000_000_000; // epoch microseconds

    // A device: a random clock id (0–1023) and seed, chosen once per install.
    let mut device = Device::new(me, 7, 0x5eed);
    device.add_space(&personal, SpaceKind::Personal);

    let mut last_id = None;
    let id = new_id(&mut last_id, now, device.clock_id)?;
    let milk = device.add_todo(&personal, &id, "Buy milk", When::Today, today, now)?;
    device.toggle_done(&milk, now + 1)?;

    // Any `Transport` will do; this one is in memory.
    let mut net = SimNetwork::new();
    net.create_space(&personal, None, None);
    let (pulled, flushed) = device.sync_space(&mut net.client(me), &personal, now + 2)?;
    assert!(pulled.failed.is_empty() && flushed.written == 1);

    for row in device.rows(&device.lists(today).logbook, today) {
        println!("✔ {}", row.title);
    }
    // Keep it for next time.
    let saved = device.to_json();
    assert_eq!(Device::from_json(&saved)?, device);
    Ok(())
}
```

`Device::sync_space` blocks until the transport answers. For a transport that waits on the network, use the async functions in `sync`. They hold the device only between awaits, so edits made while a sync waits are kept.

## How it's checked

The engine comes with Kani proofs, a Stateright model, property tests, exhaustive tests and an independent audit. [VERIFICATION.md](https://github.com/orta/todos.at/blob/main/rust/VERIFICATION.md) explains what each covers and where the engine departs from the draft spec.

## License

MIT
