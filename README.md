# attodo

An open spec for to-do apps on [atproto](https://atproto.com), using [spaces](https://atproto.com/guides/spaces) and [Atmosphere Groups](https://www.atmospheregroups.org/) for sharing. Any app that implements it reads and writes the same data, so you can use one app on your Mac, another in the terminal and a third on the web, and share lists with people who use something else entirely.

The data model follows Things 3: areas, projects, headings, to-dos, checklists and tags, plus Inbox, Today, Upcoming, Anytime, Someday and Logbook.

**Status:** Draft 0. Under discussion, not stable. Lexicons live under `at.todos.*`, published from `todos.at` ([RELEASING.md](RELEASING.md#the-lexicons)).

## What's here

| Path | What it is |
| --- | --- |
| [SPEC.md](SPEC.md) | The spec: spaces and sharing, data model, merge rules, views, repeats, sync engine |
| [lexicons/at/todos/](lexicons/at/todos/) | The lexicons: four space types and the records they hold ([listed below](#lexicons)) |
| [rust/](rust/) | The sync engine, with its proofs, model checking and tests ([VERIFICATION.md](rust/VERIFICATION.md)). On crates.io as [`attodo-sync`](rust/attodo-sync). |
| [js/sync/](js/sync/) | The same engine for JavaScript, compiled to WebAssembly. On npm as `attodo-sync`. |
| [js/atproto/](js/atproto/) | The engine on atproto, for JavaScript: its transport over `@atproto/lex-space`, finding the user's spaces, the sync loop, signing in from Node, and the lexicons' generated code. On npm as `attodo-atproto`. |
| [rust/attodo-ffi/](rust/attodo-ffi/) | The same engine as a C library, `libattodo`: JSON in and out, and syncs the app drives. Not published yet. |
| [swift/](swift/) | The engine for Swift apps on macOS and iOS, through the C library. On Swift Package Manager as [`orta/attodo-swift`](https://github.com/orta/attodo-swift). |
| [dotnet/](dotnet/) | The engine for C# and .NET apps, through the C library. Not published yet. |
| [reference/cli/](reference/cli/) | The reference app: `attodo`, to-dos in the terminal, on the two JavaScript packages. On npm as `@orta/attodo`. |
| [docs/](docs/) | Guides to building an app on the engine, in JavaScript, Rust, Swift, C# and GTK, and to writing a transport |

There is one sync engine. Apps in Rust use the crate. Apps in JavaScript use the npm package with `attodo-atproto` to reach the hosts, and apps in Swift, C# and C use the C library, all of them the same code. [docs/](docs/) shows how to build an app on each, and [RELEASING.md](RELEASING.md) covers publishing.

## How it works, briefly

- Private to-dos live in a **personal space**, one per account.
- Shared ones live in **shared spaces** that belong to an [Atmosphere Group](https://www.atmospheregroups.org/): two friends sharing an area, or a company sharing a set of projects. The group's roles decide who can read and write each one.
- attodo has no sharing scheme of its own. Members, invitations, requests to join and roles all come from Atmosphere Groups, so a group set up in any app works here, and its lists show up in every attodo app.
- Each member writes only to their own repo. A to-do is the field-by-field merge of every member's record for it, and the latest write to each field wins.
- Personal things about shared to-dos (reminders, your Today order, your own tags) live in **plans** in your personal space, so other members never see them.
- There are **no servers** beyond atproto. Apps talk only to people's PDSes and their groups' hosts, and keep a full local copy, so they work offline, and a web app can be a folder of static files that outlives its developer.

Start with [SPEC.md §2](SPEC.md#2-the-model-on-one-page).

## Lexicons

A **space type** defines a kind of space and which records it can hold. A **record** is what apps write. Every name is under `at.todos.`.

### The work

Areas, projects and to-dos. They live in both personal and shared spaces. Everyone who edits one writes their own copy, and apps merge the copies field by field ([SPEC §4](SPEC.md#4-data-model), [§5](SPEC.md#5-merging-overlays)).

| Lexicon | Kind | Written by | For |
| --- | --- | --- | --- |
| [`area`](lexicons/at/todos/area.json) | record | anyone who edits it | an ongoing area of responsibility that groups projects and to-dos |
| [`project`](lexicons/at/todos/project.json) | record | anyone who edits it | a project with notes, a deadline and a status |
| [`heading`](lexicons/at/todos/heading.json) | record | anyone who edits it | a titled section inside a project |
| [`item`](lexicons/at/todos/item.json) | record | anyone who edits it | a to-do |
| [`checklistItem`](lexicons/at/todos/checklistItem.json) | record | anyone who edits it | one line of a to-do's checklist |
| [`tag`](lexicons/at/todos/tag.json) | record | anyone who edits it | a tag, optionally nested under another |

### Your private data

Readable only by you ([SPEC §4.9](SPEC.md#49-plan-attodosplan-personal-space-only)).

| Lexicon | Kind | Written by | For |
| --- | --- | --- | --- |
| [`personalSpace`](lexicons/at/todos/personalSpace.json) | space type | you | your private space, one per account |
| [`plan`](lexicons/at/todos/plan.json) | record | you | your own layer over any to-do, project or space: reminders, Today order, personal tags, and your own When for shared to-dos |

### Sharing lists

A shared space holds lists for an Atmosphere Group, and the group's roles decide who can read and write it ([SPEC §3.2](SPEC.md#32-sharing-with-a-group), [§3.4](SPEC.md#34-space-info)). Members, invitations, requests to join and roles use Atmosphere Groups' own `org.atgrp.*` lexicons ([SPEC §3.3](SPEC.md#33-finding-joining-and-leaving)).

| Lexicon | Kind | Written by | For |
| --- | --- | --- | --- |
| [`sharedSpace`](lexicons/at/todos/sharedSpace.json) | space type | the group | lists shared with a group, where everyone who can read sees everything |
| [`spaceInfo`](lexicons/at/todos/spaceInfo.json) | record | the group | the shared space's title, description and colour |
| [`join`](lexicons/at/todos/join.json) | record | each member | adding a shared space, so all of the member's apps can find it |

### Shared definitions

| Lexicon | Kind | Written by | For |
| --- | --- | --- | --- |
| [`defs`](lexicons/at/todos/defs.json) | definitions | — | types the records share: status, schedule, repeat rule, local dates and times, positions, object references, tombstones |
