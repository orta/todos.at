# attodo in the terminal

The reference app for attodo's JavaScript packages. Everything but its commands and its UI is in [`attodo-atproto`](../../js/atproto), for other apps to use.

A to-do app for your terminal that syncs through atproto: sign in with an Atmosphere account (your Bluesky handle works), and your to-dos live in your own repo, in a [permissioned space](https://atproto.com/guides/spaces). Shared lists come from the Atmosphere Groups you're in.

It runs attodo's sync engine: the Rust implementation in [`rust/`](../../rust), compiled to WebAssembly and published as [`attodo-sync`](../../js/sync). Every attodo app uses the same engine.

## Use it

Needs Node 22 or later (tested on 26).

```sh
npm install -g @orta/attodo
attodo --demo               # try it without an account
```

From a checkout, at the repository root (building the engine needs Rust and [wasm-pack](https://crates.io/crates/wasm-pack)):

```sh
yarn install
yarn build                  # the engine, then the CLI
node reference/cli/dist/cli.js   # or `yarn workspace @orta/attodo start --demo`
```

| Command | What it does |
| --- | --- |
| `attodo` | Opens the app. Signs you in first if needed. |
| `attodo login <handle>` | Signs in through your PDS's OAuth page in the browser. The CLI is a loopback client, so nothing has to be registered. |
| `attodo logout` | Signs out. |
| `attodo sync` | Syncs once and reports problems. |
| `attodo list [today]` | Syncs, then prints a list: `inbox`, `today`, `evening`, `upcoming`, `anytime`, `someday`, `logbook` or `trash`. |
| `attodo add <title> [--when today]` | Adds a to-do. `--when` is `inbox` (the default), `today`, `evening`, `tomorrow`, `anytime` or `someday`. |
| `attodo --demo` | The full app on an in-memory network with a second, simulated member. No account needed. |

In the app:

| Key | |
| --- | --- |
| `←` `→`, `h` `l`, `Tab` | switch list (Inbox, Today, Upcoming, Anytime, Someday, Logbook, Trash, then your shared lists) |
| `↑` `↓`, `j` `k` | move |
| `n` | new to-do in the current list |
| `Enter`, `Space`, `x` | complete, or reopen |
| `e` | edit the title |
| `t` `v` `m` `a` `s` `i` | schedule: today, this evening, tomorrow, anytime, someday, inbox |
| `d` | move to the Trash; in the Trash, delete for good (asks first) |
| `u` | put back from the Trash |
| `r` | sync now |
| `?` | help |
| `q` | quit |

The app syncs when it opens, every 30 seconds, and a moment after each edit. It works offline: edits are kept and sent once the hosts can be reached. Scheduling a to-do in a shared list writes to your private plan for it (SPEC §4.9), so it only changes your own Today.

Files live in `$ATTODO_HOME`, else `$XDG_CONFIG_HOME/attodo`, else `~/.config/attodo`. They are readable only by you:

- `account.json`: the signed-in account;
- `oauth-sessions.json`, `oauth-state.json`: OAuth tokens and keys;
- `devices/<did>.json`: this device's replica of your spaces, with changes not yet sent.

## How it's built

| Path | What it is |
| --- | --- |
| `attodo-sync` (npm) | The sync engine, from `rust/attodo-sync` through `rust/attodo-wasm`. It merges, syncs, verifies, builds the lists and saves the device. It has no I/O and reaches the hosts through a `Transport`. It also provides the in-memory network that `--demo` and the tests use. |
| `attodo-atproto` (npm) | The rest of the app but its UI, from [`js/atproto`](../../js/atproto): the real `Transport`, finding your spaces, the `Controller` (the sync loop, saving, and status for the UI), and, in `attodo-atproto/node`, OAuth login as a loopback client and files. |
| `src/cli.ts` | The commands, and the demo. |
| `src/config.ts` | Where the files go. |
| `src/tui/App.tsx` | The terminal UI (Ink). |

Syncs run one at a time. Edits apply immediately, even while a sync is waiting on the network. The engine holds the device only between its awaits and keeps what was edited meanwhile. `rust/attodo-sync/tests/interleaving.rs` tests that, and `js/atproto/test/controller.test.ts` does too, through the WebAssembly boundary.

## Testing

```sh
yarn test                   # from the repository root, or here
```

`test/tui.test.tsx` drives the TUI by keystrokes, through a fake terminal. The controller's tests are in [`js/atproto/test`](../../js/atproto/test), and the engine's own tests, proofs and model checking in [`rust/`](../../rust) ([VERIFICATION.md](../../rust/VERIFICATION.md)).

## Not yet

- Areas, projects, headings, checklists and tags show up through the lists, but the app can't create or edit them yet.
- Repeating to-dos (SPEC §7) show in Upcoming and are made when they come due, but the app can't create or edit them yet.
- Creating shared lists and joining groups happen in Atmosphere Groups apps. The CLI shows the shared lists you can already read.
- Permissioned spaces are new. A PDS that doesn't support them yet shows an error at sign-in or on the first sync, and `--demo` is the way to try the app.
