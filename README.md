# attodo

An open spec for to-do apps on [atproto](https://atproto.com), using [spaces](https://atproto.com/guides/spaces) for sharing. Any app that implements it reads and writes the same data, so you can use one app on your Mac, another in the terminal and a third on the web, and share lists with people who use something else entirely.

The data model follows Things 3: areas, projects, headings, to-dos, checklists and tags, plus Inbox, Today, Upcoming, Anytime, Someday and Logbook.

**Status:** Draft 0. Under discussion, not stable. Lexicons live under `at.todos.*`, published from `todos.at`.

## What's here

| Path | What it is |
| --- | --- |
| [SPEC.md](SPEC.md) | The spec: spaces and sharing, data model, merge rules, views, repeats, sync engine |
| [lexicons/at/todos/](lexicons/at/todos/) | The lexicons: four space types and the records they hold ([listed below](#lexicons)) |

## How it works, briefly

- Private to-dos live in a **personal space**, one per account.
- Shared ones live in **shared spaces**, one per group of people: an area shared with a friend, or a set of projects shared with a company.
- To see what someone shares with you, add their handle. If they haven't shared anything with you yet, you can ask, and they approve and pick which lists you get.
- Each member writes only to their own repo. A to-do is the field-by-field merge of every member's record for it, and the latest write to each field wins.
- Personal things about shared to-dos (reminders, your Today order, your own tags) live in **plans** in your personal space, so other members never see them.
- There are **no servers** beyond atproto. Apps talk only to people's PDSes and keep a full local copy, so they work offline, and a web app can be a folder of static files that outlives its developer.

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

A shared space holds lists for one group of people ([SPEC §3.2](SPEC.md#32-sharing-recipes), [§3.4](SPEC.md#34-space-info)).

| Lexicon | Kind | Written by | For |
| --- | --- | --- | --- |
| [`sharedSpace`](lexicons/at/todos/sharedSpace.json) | space type | the owner | lists shared with specific people, where every member sees everything |
| [`spaceInfo`](lexicons/at/todos/spaceInfo.json) | record | the owner | the shared space's title, description and colour |
| [`join`](lexicons/at/todos/join.json) | record | each member | accepting a shared space, so all of the member's apps can find it |

### Finding lists and asking for access

Each account that shares has one directory and, optionally, one requests space, both found from its handle alone ([SPEC §3.3](SPEC.md#33-directories-requests-and-joining)).

| Lexicon | Kind | Written by | For |
| --- | --- | --- | --- |
| [`directory`](lexicons/at/todos/directory.json) | space type | the owner | an index of the account's shared spaces, readable by everyone it shares at least one with |
| [`directoryEntry`](lexicons/at/todos/directoryEntry.json) | record | the owner | one shared space in the directory: its URI only, never its title |
| [`requests`](lexicons/at/todos/requests.json) | space type | the owner | where people ask for access: anyone can write, only the owner can read |
| [`request`](lexicons/at/todos/request.json) | record | the person asking | one request for access, with an optional message |
| [`decision`](lexicons/at/todos/decision.json) | record | the owner | approving or refusing a request, visible only to the owner |

### Shared definitions

| Lexicon | Kind | Written by | For |
| --- | --- | --- | --- |
| [`defs`](lexicons/at/todos/defs.json) | definitions | — | types the records share: status, schedule, repeat rule, local dates and times, positions, object references, tombstones |
