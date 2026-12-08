# attodo sync, in Rust

attodo's sync engine: how overlays merge (SPEC.md §5), how a device keeps a
replica in step with atproto hosts (§8), adoption (§5.7), the views built on
top (§6), and the to-do operations apps share. There is one engine. Rust
apps use the crate, and JavaScript apps use the same code compiled to
WebAssembly.

| Crate | Published as | What it is |
| --- | --- | --- |
| [`attodo-sync`](attodo-sync) | [crates.io](https://crates.io/crates/attodo-sync) `attodo-sync` | The engine. No I/O: hosts are reached through a `Transport` trait, and `sim` implements one in memory with the reference PDS's semantics. |
| [`attodo-wasm`](attodo-wasm) | [npm](https://www.npmjs.com/package/attodo-sync) `attodo-sync` | The engine for JavaScript, through wasm-bindgen: a `Device` class, a `Transport` interface for apps to implement, and the simulated network. Everything crosses as plain JSON ([`attodo-json`](attodo-json)). The npm package is in [`../js/sync`](../js/sync). |
| [`attodo-ffi`](attodo-ffi) | — (built from source for now) | The engine as a C library, `libattodo`, for Swift, C#, GTK and anything else that can call C: the npm package's API in JSON, and a sync loop the app drives. Header: [`attodo-ffi/include/attodo.h`](attodo-ffi/include/attodo.h). |
| [`attodo-json`](attodo-json) | — | What the WebAssembly build and the C library share: every `Device` method by name, the JSON shapes, and their boundary tests. |
| [`attodo-model`](attodo-model) | — | Exhaustive model checking of the engine with Stateright. |

[`../reference/cli`](../reference/cli) is a terminal app on the npm package. [`../docs`](../docs) has guides for building apps on the engine in JavaScript, Rust, Swift, C# and GTK.

[VERIFICATION.md](VERIFICATION.md) says what is proved, model-checked and
tested, what an independent audit found and what changed, where this
implementation departed from draft 0 of the spec and why (draft 1 adopts
those changes), and where it still differs from draft 1.

## Layout of `attodo-sync`

| Module | SPEC | |
| --- | --- | --- |
| `syntax`, `tid`, `datetime`, `value`, `cid`, `lthash` | §4.2, §5.2 | atproto primitives: string formats, TIDs, datetimes, the data model and its DRISL encoding, CIDs, LtHash |
| `schema` | §4, §5.5 | collections, registers and their validation |
| `overlay` | §5.1–5.2, §5.5 | parsing a record into registers with clocks; the register order |
| `merge` | §5.3 | merging overlays into an object |
| `own` | §5.4, §5.6 | the user's own records: the high-water copy and its join, tombstones |
| `replica` | §8.3 | a device's copy of every space it syncs |
| `pull` | §8.4 | verifying op logs and snapshots against commits |
| `adopt` | §5.7 | copying a departed writer's winning entries |
| `plan` | §4.9 | plans and their record keys |
| `device` | §5.4, §8.4–8.6 | one device: edits, the write budget, and blocking wrappers for syncing |
| `sync` | §8.4–8.6 | pull, flush and sync, as async functions that hold the device only between awaits |
| `views` | §5.8, §6 | repair rules and lists |
| `repeat` | §7 | the dates a repeat rule gives, and which occurrence is due |
| `moves` | §5.6 | moving objects to another space |
| `position` | §4.2 | positions between others, and as few new ones as an order needs |
| `todos` | §6.1, §7 | to-dos as apps use them: add, complete, schedule, reorder, trash, make repeats, and the rows a list shows |
| `persist` | | a device as JSON, between runs |
| `transport`, `sim` | §8.2 | the host interface, and an in-memory host |

## Running the checks

```sh
cargo test                                    # unit, scenario, audit, vector, property and quick model tests
PROPTEST_CASES=200000 cargo test --release -p attodo-sync --test properties   # about 4 minutes
cargo test --release -p attodo-model -- --ignored    # the long model-checking runs (flaky_departure: 15 million states)
cargo kani -p attodo-sync -j 8                 # proofs; needs Kani (cargo install --locked kani-verifier && cargo kani setup)
cargo run --release -p attodo-model -- race explore  # browse the state space at localhost:3000
cargo build -p attodo-wasm --target wasm32-unknown-unknown   # the bindings compile for wasm
(cargo build -p attodo-ffi && cc attodo-ffi/tests/smoke.c -Iattodo-ffi/include target/debug/libattodo.a -lpthread -ldl -lm -o target/smoke && target/smoke)   # the C library, from C
(cd .. && yarn install && yarn build && yarn test)    # the npm package, and the CLI's tests through it
```

The toolchain is pinned in `rust-toolchain.toml`. Kani 0.68 needs its own
toolchain and is run as `cargo +1.93.1 kani` if the pinned one differs.

## Building the npm package

```sh
cd .. && yarn workspace attodo-sync build     # needs wasm-pack (cargo install wasm-pack)
```

`../js/sync/build.mjs` runs wasm-pack twice. The Node build is CommonJS and
loads the WebAssembly synchronously. The browser build is an ES module that loads
it before exporting. Both use one `package.json` (`exports` picks the build).
[RELEASING.md](../RELEASING.md) covers publishing to crates.io and npm.
