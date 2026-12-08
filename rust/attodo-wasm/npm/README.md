# attodo-sync

The sync engine for [attodo](https://tangled.org/orta.io/todos.at), an open spec for to-do apps on [atproto](https://atproto.com), for JavaScript. It is the Rust engine ([`attodo-sync` on crates.io](https://crates.io/crates/attodo-sync)) compiled to WebAssembly, not a port. Every attodo app runs the same code, so they all agree on what "done" or "today" means and on what each list holds.

To-dos live in permissioned spaces: a private one per account, and shared ones that belong to an Atmosphere Group. Each member writes only to their own repo. The engine merges everyone's copies field by field, verifies what it pulls against each repo's commits, and works offline.

```sh
npm install attodo-sync
```

It works the same in Node (22 or later) and in browsers or bundlers. The browser build loads its WebAssembly with top-level `await`. For control over how the WebAssembly loads, `attodo-sync/web` exports `init` and `initSync`.

## Use

```ts
import { Device, SimNetwork } from 'attodo-sync'

const me = 'did:plc:alice'
const personal = `at:space/${me}/at.todos.personalSpace/self`
const today = '2026-12-06' // the user's local date

// Once per install: a random clock id (0–1023) and seed.
const device = new Device(me, 7, 0x5eedn)
device.addSpace(personal, 'personal')

const milk = device.addTodo(personal, 'Buy milk', 'today', today, Date.now() * 1000)
device.toggleDone(milk, Date.now() * 1000)

// Your transport, or the in-memory network for demos and tests.
const net = new SimNetwork()
net.createSpace(personal)
const report = await device.syncSpace(net.client(me), personal, Date.now() * 1000)

for (const row of device.rows(device.lists(today).logbook, today)) console.log('✔', row.title)

// Keep it for next time: plain JSON.
const saved = device.toJson()
const again = Device.fromJson(saved)
```

Times are epoch microseconds. Dates are `YYYY-MM-DD`. Spaces are space references (`at:space/<did>/<type>/<key>`).

### Reading

| | |
| --- | --- |
| `lists(today, utcOffsetMinutes?)` | Inbox, Today, Evening, Upcoming, Anytime, Someday, Logbook and Trash (SPEC §6), as `Listed[]` |
| `spaceList(space)` | everything active in one space: a shared list's own view |
| `rows(listed, today)` | what to show for each: title, notes, state, date, deadline, evening, project, area, tags, assignees, reminder, whether it repeats, list title |
| `object(ref)` | one object: its registers, extensions included, where it is, and whether it's active |
| `objects(space, collection)` | every object of one collection, in order: a space's areas or tags, say |
| `checklist(ref)` | a to-do's steps, in order |
| `plan(subject)` | the user's private plan for an object or a space (§4.9) |
| `occurrences(ref, after, limit)` | the coming dates of a repeating to-do (§7) |
| `movedTo(ref)` | where something moved to another space is now |
| `spaces()`, `spaceTitle(space)`, `personalSpace()` | the spaces this device syncs |
| `pending()` | how many changes haven't reached the hosts yet |
| `rejected(space)` | changes a host refused; `dismissRejected(space, path?)` forgets them |

### Editing

`addTodo`, `setTitle`, `setNotes`, `toggleDone`, `setState`, `schedule`, `trash` and `deleteForever` apply at once, offline too, and are sent on the next sync. Scheduling a to-do in a shared list sets the user's private plan for it (§4.9), so the others don't see it. When the engine refuses an edit, it throws an `Error` named `EditFailure`. Its `code` says why: `ReadOnly`, `Deleted`, `NotFound`, `TooLarge`, `InvalidValue`, `UnknownSpace`, `Template` (a repeat still to come can't be completed or scheduled) or `Unsent` (`removeSpace` would lose changes).

`create`, `set` and `setPlan` work on everything else in the spec: areas, projects, headings, checklists and tags, every register, and your app's own data in extensions (§4.10):

```ts
const now = Date.now() * 1000
const work = device.create(personal, 'at.todos.area', { title: 'Work' }, now)
const ship = device.create(personal, 'at.todos.item', { title: 'Ship v2', placement: { area: work.id } }, now)
device.set(ship, 'deadline', '2026-12-24', now)
device.setPlan(ship, 'ext:com.example.planner.effort', { points: 3 }, now)
device.plan(ship).ext?.['com.example.planner.effort'] // { points: 3 }
```

- `set` changes the object, which every member of a shared list sees. `setPlan` changes the user's own layer over it, which nobody else does.
- A register is replaced whole. `undefined` or `null` clears it.
- Name extensions with an NSID under a domain you control. Their numbers are integers: atproto records can't hold fractions.
- A register the lexicon doesn't declare, or a value that isn't atproto data, throws a `TypeError`.

| | |
| --- | --- |
| `reorder(refs, now)` | puts objects of one space in this order |
| `reorderToday(refs, today, now)` | orders the user's Today, which nobody else sees |
| `positionBetween(before?, after?)` | one `position` between two others, to set yourself |
| `moveToSpace(ref, space, now, placement?)` | moves an area, project or to-do to another space, with everything in it (§5.6) |
| `clearPlan(subject, now)` | removes the user's plan |
| `materializeRepeats(today, now, utcOffsetMinutes?)` | makes the repeating to-dos that came due (§7): call it after each round of syncing |
| `joinList(space, now)`, `leaveList(space)` | adds a shared list to all the user's apps, or takes it away (§3.3) |
| `removeSpace(space, discard?)` | stops syncing a space on this device |
| `adoptNow(space, did)` | keeps a departed member's edits without waiting (§5.7) |

### Syncing

`syncSpace(transport, space, nowMicros)` pulls every writer's changes, then sends the user's. It rejects, with an `Error` named `SyncFailure` and a `code`, only if the space couldn't be synced at all (offline, rate limited, access lost). Problems with a single repo or a refused write go in the report it resolves to. Edits made while it runs apply at once and are kept. One sync per device runs at a time.

## Writing a transport

The engine does no I/O. It calls five methods on the transport you pass it, which talk to the hosts (SPEC §8.2):

```ts
interface Transport {
  listWriters(space: string, since: string | undefined, cursor: string | undefined): Promise<Result<WritersPage>>
  listRepoOps(space: string, repo: string, since: string, cursor: string | undefined): Promise<Result<OpsPage>>
  getRecord(space: string, repo: string, path: RecordPath): Promise<Result<{ cid: string; value: JsonValue } | undefined>>
  getSnapshot(space: string, repo: string): Promise<Result<Snapshot>>
  applyWrites(space: string, writes: Write[]): Promise<Result<WriteOk>>
}
```

Routing each call to the right host, OAuth, space credentials and checking response MACs are the transport's job. The engine verifies the rest itself: op logs and snapshots against the repo's commit, and CIDs against values.

- Answer `{ ok: true, value }` or `{ ok: false, error }`. `error` is a `TransportError`: `network`, `server` (5xx), `rateLimited` (429, with `retryAfterMs`), or `xrpc` with the error's name. A method that throws counts as a network error.
- Everything is plain JSON. TIDs and CIDs are strings. Record values are in the data model's JSON form (`$link`, `$bytes`), which `lexToJson` and `jsonToLex` from `@atproto/lex-json` convert. A commit's `data` is `{ $bytes }`.
- An answer the engine can't read counts as an invalid response from the host. That space is tried again on the next sync.

The package's type definitions document every shape. [`attodo-atproto`](https://www.npmjs.com/package/attodo-atproto) is a complete transport over `@atproto/lex-space`, released with this package. It also finds the user's spaces. The [`@orta/attodo`](https://www.npmjs.com/package/@orta/attodo) terminal app uses both.

## License

MIT
