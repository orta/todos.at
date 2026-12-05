# attodo: interoperable to-dos on atproto spaces

**Status:** Draft 0, 2026-12-05. Nothing here is stable.
**Namespace:** `at.todos.*`, published from the domain `todos.at` (§3.1).

MUST, SHOULD and MAY are used as in RFC 2119. "Spaces" means atproto permissioned spaces as specified in [proposal 0016](https://github.com/bluesky-social/proposals/tree/main/0016-permissioned-data) (public beta, December 2026). "Groups" means [Atmosphere Groups](https://www.atmospheregroups.org/spec/) (beta, December 2026), whose `org.atgrp.*` lexicons Bluesky PBC publishes. Statements marked *(unverified)* still need checking against the reference implementations.

---

## 1. Goals

- **One data set, many apps.** Anyone can build a to-do app against these lexicons and see the same lists, in the same state, as every other conforming app.
- **Share per list, with groups.** One set of projects can go to a group of two friends, another to a company's group, and everything else stays private. Groups are Atmosphere Groups, so members, invitations and roles set up in any app that uses them work here too. attodo has no sharing scheme of its own.
- **A familiar model.** Areas, projects, headings, to-dos, checklists and tags, with Inbox, Today, Upcoming, Anytime, Someday and Logbook views.
- **Backendless.** An attodo app talks only to atproto: the PDSes of the people it syncs with, the hosts of the groups it shares with, plus DNS and DID resolution (§8.2). There is no app server, AppView, relay or push service, so an app keeps working, sharing included, after its developer stops running anything. A web app can be a folder of static files.
- **Local-first.** Every app keeps a full replica of the user's spaces, works offline against it, and syncs when it can (§8.1).
- **A small sync engine.** Implementable in a few thousand lines in any language, and the same engine in browsers, native apps and CLIs (§8).

Not in this draft: end-to-end encryption (spaces give access control, not confidentiality; §11), collaborative editing inside a note, comments and activity feeds, attachments, calendar events.

## 2. The model on one page

```
 Personal space: one per account, only you              Shared space: under a group, for its members
 at:space/{you}/at.todos.personalSpace/self           at:space/{group}/at.todos.sharedSpace/{tid}
┌───────────────────────────────────┐                  ┌───────────────────────────────────────────┐
│ areas, projects, headings, to-dos,│                  │ spaceInfo (the group's copy only)         │
│ checklist items, tags             │                  │ areas, projects, headings, to-dos,        │
│                                   │                  │ checklist items, tags, joins              │
│ plans ── point at objects ────────┼─────────────────▶│                                           │
│   anywhere: your reminders,       │                  │  alice's repo        bob's repo           │
│   Today order, personal tags,     │                  │  item/3mfa… {title,  item/3mfa… {status}  │
│   your own When for shared items  │                  │    notes, status}                         │
└───────────────────────────────────┘                  │       └──── merged per field ────┘        │
                                                       └───────────────────────────────────────────┘
```

Three ideas carry the design:

1. **A space is the unit of sharing, and a group decides who is in it.** Every shared space belongs to an Atmosphere Group, and the group's roles decide who can read and write it. Access is all-or-nothing: everyone who can read a space sees everything in it. To share a project with someone, the project lives in a space of a group you're both in.
2. **Objects are merged overlays.** In a space, each member can only write to their own repo. So a to-do is not one record. Everyone who has touched it has their own record for it, under the same record key, holding the fields they set. Readers merge those records field by field, and the latest write to each field wins (§5).
3. **Objects describe the work; plans describe you.** Fields every member should agree on (title, done, deadline, project) live on the object. Fields that belong to one person (reminders, Today order, personal tags, when *you* will do a shared to-do) live in plan records in that person's personal space (§4.9).

A single sync server could put every change into one order. Spaces have no such sequencer across members (each PDS orders only its own repo), so attodo puts a clock on every field instead (§5).

## 3. Spaces and groups

### 3.1 Space types

| Space type | Authority | Key | Policy | Collections |
| --- | --- | --- | --- | --- |
| `at.todos.personalSpace` | the user | `literal:self` | `com.atproto.personalspace.policy` | area, project, heading, item, checklistItem, tag, plan |
| `at.todos.sharedSpace` | a group | any (a TID SHOULD be used) | `org.atgrp.policy` | spaceInfo, join, area, project, heading, item, checklistItem, tag |

A shared space MUST belong to an Atmosphere Group and use its `org.atgrp.policy` (§3.2). attodo has no other way to share, so a client MUST NOT create a shared space with any other policy. A policy that needs a server outside atproto, such as `com.atproto.managedspace.policy`, which asks a managing app's server about every access, MUST NOT be used either (§1). A group host is not that kind of server. It is the group account's PDS, chosen by the group rather than by any app, and every app talks to the same one (§8.2).

A space type is an OAuth consent boundary, and PDSes and group hosts check writes against its `collections` list, so they and apps must be able to fetch these lexicons. They are published with atproto lexicon resolution:

- a DNS TXT record at `_lexicon.todos.at` holds `did=<DID>`, naming the account that publishes the schemas;
- that account's repo holds one `com.atproto.lexicon.schema` record per lexicon, keyed by its NSID (e.g. `at.todos.item`).

The JSON files in `lexicons/at/todos/` are the source for those records. Adding a collection means republishing the space types that hold it (§10). *(Unverified: whether group hosts accept space types they haven't seen before, and whether they resolve their lexicons to check writes. The Atmosphere Groups spec leaves app spaces to each app.)*

Every attodo account has exactly one personal space, `at:space/{did}/at.todos.personalSpace/self`. A client that finds none (§3.3) creates it with `com.atproto.space.createSpace` (`spaceType: at.todos.personalSpace`, `skey: self`, personalspace policy). It MUST treat `SpaceAlreadyExists` as success, because another device may have won the race.

Shared-space skeys SHOULD be TIDs, not names: the skey appears in every URI and link (§11).

### 3.2 Sharing with a group

An [Atmosphere Group](https://www.atmospheregroups.org/spec/) is an account of its own: a DID with a repo and spaces on a **group host**, which works like a PDS for group accounts. A group has two spaces of its own:

- `org.atgrp.members` holds its roster, its roles (`org.atgrp.role`) and an index of its other spaces (`org.atgrp.space`). Each member has an `org.atgrp.membership` record, written by the group, and an `org.atgrp.confirmation` they write themselves.
- `org.atgrp.meta` holds its name and picture (`org.atgrp.about`).

People act for a group with their own accounts. The group host signs them in through their own PDS and gives the app a session for the group account, limited to what their roles allow.

attodo uses groups as they are. It defines no members, invitations, requests or roles of its own. To share a list with a group, put it in one of the group's shared spaces:

**Private.** Put it in the personal space.

**With a group.** Move the area or project into one of the group's shared spaces (§5.6). If the group has none, someone whose roles let them create spaces makes one with a group session (§3.5). They call `com.atproto.space.createSpace` at the group host with `spaceType: at.todos.sharedSpace`, a TID skey, and a policy such as:

```json
{
  "$type": "org.atgrp.policy",
  "grants": [
    { "role": "member", "read": true, "write": true },
    { "role": "admin", "read": true, "write": true,
      "permissions": ["space:at.todos.sharedSpace?collection=at.todos.spaceInfo"] }
  ]
}
```

In the same session, the client writes the space's `spaceInfo` as the group (§3.4). The group host adds the new space to the group's index, which is how the other members find it (§3.3).

- Each grant gives one role access. A member gets the union of their roles' grants.
- A role with `read` and `write` can edit. A role with `read` alone can read, but its members aren't in the space's writer set, so nothing they write syncs. Clients MUST NOT offer editing to members without `write`.
- `permissions` lists what someone acting as the group may do in this space. The role that looks after the list needs permission to write `spaceInfo` *(unverified: the exact permission string)*.
- `unlisted` SHOULD NOT be set. It leaves the space out of the group's index, so members could only find it from a link.

**With one person.** Sharing with one person means sharing with a group of two. To offer "share with @handle", a full client creates a group at a group host the user picks (OAuth with `prompt=create`), invites the person (§3.3) and creates the group's first shared space as above. The person sees the list once they accept. It's an ordinary group, so either of them can invite a third person later.

**With an organisation.** Use the organisation's group, with one shared space per audience: for example, one granting `member` for lists everyone at the company sees, and another granting a `design` role for the design team's lists. Admins approve people and assign roles with their own accounts, in any app that manages Atmosphere Groups.

**Public read** (e.g. a published roadmap). Set `publicRead: true` on the policy. Anyone can read the space, but only members whose roles have `write` can write to it. Someone outside the group can't write a `join` record, so their client remembers a public list by writing a plan for the space (§4.9).

### 3.3 Finding, joining and leaving

**Finding lists.** A member's lists are the shared spaces of their groups that they can read:

```
discover():
  for each members space in listSpaces(spaceType: org.atgrp.members):   # groups you've confirmed
    read the group's org.atgrp.space records in it
    for each indexed space of type at.todos.sharedSpace:
      try authorizeSpaceSync; keep the ones that succeed
  add listSpaces(spaceType: at.todos.sharedSpace)                         # lists you've joined
  show readable lists you haven't joined as available,
    titled from their spaceInfo, under the group's org.atgrp.about displayName
```

The personal space is found with `listSpaces(spaceType: at.todos.personalSpace)`. `listSpaces` returns spaces the account owns or has written to. So a group appears once the user has written their `confirmation` in its members space, and a list appears once they've joined it. *(Unverified: that the reference PDS lists a group's members space after a member writes a confirmation there.)* A client watches its groups' members spaces on each poll, so new lists show up on their own (§8.8).

**Joining a list.** Being able to read a list doesn't add it to your apps. To add it, the client writes `at.todos.join` (rkey `self`) into the user's own repo in the space. Having written to the space makes it show up in `listSpaces` for every app and device the user has.

**Invitations.** A group invites someone by writing an `org.atgrp.invite` record into the invitee's `org.atgrp.inbox`. Every user hosts their own inbox with `publicWrite` set, so any group can write an invitation there but only the user can read it. A client that lets people accept invitations:

1. creates the user's inbox if it doesn't exist (`com.atproto.space.createSpace` with `spaceType: org.atgrp.inbox`, `skey: self`, and a `com.atproto.memberspace.policy` with `publicWrite: true` and no members), treating `SpaceAlreadyExists` as success;
2. checks it for invitations on each poll (§8.8), and shows each one with the group's name and picture from its `meta` space;
3. accepts an invitation by calling `org.atgrp.requestJoin` at the group's host with the invitation's URI. It then writes the user's `org.atgrp.confirmation` (rkey `self`) into the user's own repo in the group's members space, and carries on as in `discover`.

Someone without an inbox can't be invited. Give them the group's handle instead, so they can ask to join.

**Asking to join.** Apps MAY accept a group's handle or a pasted `at:space/…` URI wherever they offer to add a list. If the user isn't in the group, the client offers "Ask to join", which calls `org.atgrp.requestJoin` with an optional message. The answer is `admitted`, or `pending` until an admin decides. While a request is pending, the client tries `authorizeSpaceSync` on the group's members space on each poll. That succeeds once the user is admitted. The client then writes the confirmation and carries on as in `discover`. `org.atgrp.cancelJoinRequest` withdraws a request, and a client MAY stop checking after 30 days.

**Managing the group.** Inviting people, answering join requests (`org.atgrp.listJoinRequests`, `org.atgrp.denyJoinRequest`, and writing a `membership` to admit someone), roles and moderation all follow the Atmosphere Groups spec. A client MAY offer them. A client that creates a group for sharing SHOULD at least offer inviting people to it (§3.2). Changes made in any app apply here, because access comes from the group.

**Leaving.** To leave a list, delete your `join` record. To leave the group, call `org.atgrp.leaveGroup` and delete your confirmation. That takes you out of all of the group's spaces. A leaving member SHOULD NOT call `clearRecords`, because their overlays may hold the winning values for other people's work (§5.7).

**Losing access.** Removing someone from a group, or taking `write` away from one of their roles, removes them from the writer set of the group's spaces. A client that does either MUST adopt first (§5.7). Groups apps that know nothing about to-dos won't, so the other members' fallback adoption is what normally catches it. A joined space the user can no longer read fails `authorizeSpaceSync` with `AccountNotAuthorized`. The client shows it as "no longer shared with you" and stops syncing it.

### 3.4 Space info

The group writes `at.todos.spaceInfo` (rkey `self`) into its own repo in each shared space: the list's title, description and colour. A client that creates a shared space SHOULD write it in the same group session. Clients MUST ignore `spaceInfo` records in any other member's repo. The group's own name and picture come from its `org.atgrp.about`.

### 3.5 OAuth scopes

A client has up to two kinds of session: the user's, at their own PDS, and a group's, at the group's host, for people who create lists or manage the group.

The user's session requests:

| Scope | For |
| --- | --- |
| `space:at.todos.personalSpace?manage=create` | creating the personal space |
| `space:at.todos.personalSpace` | reading and writing it |
| `space:at.todos.sharedSpace?authority=*` | reading and writing the shared spaces of the user's groups |
| `include:org.atgrp.authParticipate` | confirming membership, creating and reading the inbox, asking to join and leaving groups |
| `space:org.atgrp.members?authority=*&action=read` | reading the space index of the user's groups |

A group session requests:

| Scope | For |
| --- | --- |
| `space:at.todos.sharedSpace?manage=create&manage=update` | creating shared spaces and changing their grants |
| `space:at.todos.sharedSpace?collection=at.todos.spaceInfo` | writing `spaceInfo` as the group |
| `include:org.atgrp.authManageMembers` | inviting people and answering join requests, for clients that offer it |

The group host grants a session only what the signed-in person's roles allow. By default, only admins can create spaces. *(Unverified: whether `authParticipate` already covers reading a group's index, and the exact form of the group-session scopes.)* A read-only client, such as a CLI that only lists Today, needs only the personal, shared and members scopes, with `action=read`.

## 4. Data model

### 4.1 Identity

An object is identified by **(space, collection, id)**. The id is the record key, chosen by the creating client. It SHOULD be a TID. Importers MAY keep the source app's id when it is a valid record key, which makes re-imports idempotent. Because the collection is part of an object's identity, turning a to-do into a project is a move (§5.6).

References between objects (a to-do's project, a project's area, a tag's parent) are bare ids and always point into the same space. Plans point into other spaces with `at.todos.defs#objectRef`.

Every object record has four special properties:

- `createdAt`: written by the creator. Its presence is what makes an object exist (§5.3).
- `deleted`: a permanent tombstone (§5.6).
- `clock`: one TID per register (§5.2).
- `ext`: app extensions, keyed by NSID (§4.10).

Every other top-level property is a **register**: a single value, replaced whole, with its own clock. Each entry in `ext` is a register too.

### 4.2 Value types

| Type | Format | Use |
| --- | --- | --- |
| local date | `YYYY-MM-DD`, no time zone | schedule dates, deadlines. "Today" is the viewer's local date. |
| local time | `HH:MM`, 24-hour, no time zone | reminders |
| datetime | atproto datetime (an instant) | when something happened: `createdAt`, `status.at`, `deleted.at` |
| position | order-key string, max 256 bytes | sibling order |

**Positions.** Siblings sort by comparing positions as byte strings, ties broken by id. Writers generate a key strictly between the neighbours using any fractional-indexing algorithm. The base-62 alphabet `0-9A-Za-z` of the widely ported `fractional-indexing` library is RECOMMENDED. Siblings without a position sort after those with one, by `createdAt` then id. Two members reordering concurrently can produce equal keys. That is harmless: ties fall back to id, and the next reorder separates them.

### 4.3 Area (`at.todos.area`)

An ongoing area of responsibility. It groups projects and to-dos and is never completed.

| Register | Type | Notes |
| --- | --- | --- |
| `title` | string | |
| `tags` | tag ids | |
| `placement` | `{ position }` | order in the sidebar |

### 4.4 Project (`at.todos.project`)

| Register | Type | Notes |
| --- | --- | --- |
| `title`, `notes` | string | notes are plain text; apps MAY render CommonMark |
| `status` | `{ state, at, by }` | `open` / `completed` / `canceled` |
| `schedule` | `{ start, date, evening }` | §6.1 |
| `deadline` | local date | |
| `placement` | `{ area, position }` | no area means loose in the space |
| `tags` | tag ids | |
| `trashed` | boolean | |
| `repeat`, `instanceOf` | | repeating projects, §7 |

Completing or canceling a project SHOULD complete or cancel its open to-dos in the same `applyWrites` call. A to-do left open in a completed project is still treated as done (§6.3).

### 4.5 Heading (`at.todos.heading`)

A titled section in a project.

| Register | Type | Notes |
| --- | --- | --- |
| `title` | string | |
| `placement` | `{ project, position }` | |
| `archived` | boolean | archived headings and their to-dos go to the Logbook |

### 4.6 To-do (`at.todos.item`)

The collection is called `item` so the NSID doesn't read `at.todos.todo`. The spec still calls these to-dos.

| Register | Type | Notes |
| --- | --- | --- |
| `title`, `notes` | string | |
| `status` | `{ state, at, by }` | `by` records who ticked it, which matters once lists are shared |
| `schedule` | `{ start, date, evening }` | shared When; members can override it for themselves with a plan |
| `deadline` | local date | |
| `placement` | `{ area, project, heading, position }` | at most one of area or project; heading requires project |
| `tags` | tag ids | tags in the same space |
| `assignees` | DIDs | who is doing it |
| `trashed` | boolean | |
| `repeat` | rule | present on repeating templates only (§7) |
| `instanceOf` | `{ template, date }` | present on repeat instances only |

A to-do with no area or project is loose in its space. In the personal space, a loose to-do with `schedule.start = inbox` and no date is in the Inbox.

### 4.7 Checklist item (`at.todos.checklistItem`)

| Register | Type | Notes |
| --- | --- | --- |
| `title` | string | |
| `status` | `{ state, at, by }` | |
| `placement` | `{ item, position }` | at most 100 per to-do |

Checklist items are separate objects rather than an array inside the to-do. That way two people ticking different items at once don't overwrite each other.

### 4.8 Tag (`at.todos.tag`)

| Register | Type | Notes |
| --- | --- | --- |
| `title` | string | |
| `shortcut` | one character | personal space only |
| `placement` | `{ parent, position }` | tags nest |

Tags belong to a space and apply only to objects in that space. A tag you want on a shared to-do for your own use goes on your plan for it (§4.9).

### 4.9 Plan (`at.todos.plan`), personal space only

A plan is your personal layer over one object or space, wherever it lives. Other members never see it.

| Register | Type | Notes |
| --- | --- | --- |
| `schedule` | `{ start, date, evening }` | your When for a shared object. Overrides the object's own schedule for you. MUST NOT be set for personal-space objects, whose schedule lives on the object. |
| `reminder` | `{ time }` | fires at `time` on the effective schedule date |
| `todayPosition` | position | order in your Today |
| `deadlineDismissed` | local date | the deadline you dismissed from Today. It stops applying when the deadline changes. |
| `tags` | tag ids | tags from your personal space |
| `placement` | `{ area, position }` | for a shared project or space: where it sits in your sidebar, optionally under one of your personal areas |
| `include` | `all` / `assigned` / `none` | for a shared space, area or project: which of its to-dos reach your Today, Upcoming, Anytime and Someday (§6.2) |

Plans use the same register and clock rules as objects, but have no `createdAt` or `deleted`: a plan is deleted outright once its subject is gone. `subject` is fixed at creation.

**Plan record keys** are derived from the subject so every device and app finds the same record:

```
subjectKey = space                               (plan for a space)
           | space + " " + collection + " " + id (plan for an object)
rkey       = first 32 hex characters of sha256(utf8(subjectKey)), lowercase
```

### 4.10 App extensions

An app that needs to store something attodo doesn't define, such as a time estimate or a link to an issue in another tracker, puts it in the `ext` property of the object or plan, under an NSID the app controls. Each entry is an **extension**. (An app can't add a collection of its own instead, because PDSes only accept the collections a space type lists, §3.1.)

```
alice  item/3mfa  = { createdAt, title: "Ship v2",
                      ext:   { "com.example.timer.estimate": { minutes: 90 } },
                      clock: { title: t1, ext: { "com.example.timer.estimate": t2 } } }

alice  plan/9c41… = { subject: { space, collection: at.todos.item, id: 3mfa },
                      ext:   { "com.example.timer.tracked": { minutes: 45 } },
                      clock: { ext: { "com.example.timer.tracked": t3 } } }
```

Here a time-tracking app at `timer.example.com` puts the estimate on the to-do, where every member sees it. It puts the time Alice has spent on Alice's plan, where only she does.

**Naming.** Each key in `ext` is an NSID under a domain the app's developer controls, just as lexicons are named. Readers ignore keys that aren't valid NSIDs. Extensions sit under `ext`, so they can't collide with registers attodo adds later, and their keys are NSIDs, so they can't collide with each other. The NSID SHOULD resolve to a published lexicon (§3.1) whose `main` definition is an `object` describing the value, so that other apps can validate the extension and build on it.

**Merging.** Each entry in `ext` is its own register, with its clock at `clock.ext[key]` (§5.2), so two apps writing different extensions never overwrite each other. Extensions merge like every other register (§5.3). An extension is cleared by removing its key and keeping its clock. Extensions carry through adoption (§5.7) and moves (§5.6) with no extra work. Each value is replaced whole, so parts that change independently SHOULD be separate extensions (`com.example.timer.estimate` and `com.example.timer.colour`, not one object holding both). Checklist items are separate objects for the same reason (§4.7).

**Object or plan.** The rule from §2 applies. Data about the work goes on the object: an estimate, a linked issue. Data about one person goes on their plan for the object (§4.9): time *you* tracked, *your* star, the id of the event in *your* calendar.

**Size.** Each extension SHOULD stay under 4 KiB, because every member syncs it. Larger or growing data, such as a history or a log, belongs in the app's own storage, with the extension holding a reference to it.

**What an extension must not do:**

- **Replace a core register.** If attodo has a field for it (status, deadline, project, assignees), the app MUST use that field. An app that kept its own "done" flag would show the to-do as done in that app and open in every other.
- **Change the lists.** Views (§6) ignore extensions, so an item is in Today in every app or in none. Apps MAY offer extra views and filters built on their extensions.
- **Hold secrets.** Tokens, passwords and API keys MUST NOT go in an extension. Members, their apps and PDS operators can all read it (§11).

**Other apps' extensions.** An app that doesn't know an extension ignores it, and keeps it when rewriting its own overlay (§5.4). An app MAY write another app's extension if it follows that extension's published lexicon, which is how several apps come to share one. An app that reads an extension:

- MUST check it against the extension's lexicon and drop it if invalid, as with any register (§5.5);
- MUST cope with it being out of date, because another app may have renamed or completed the to-do without touching it.

**Repeats.** Materializing an instance (§7) doesn't copy extensions, because some of them, such as a linked issue, must not be duplicated. The app that owns an extension MAY add it to instances itself.

## 5. Merging overlays

### 5.1 Overlays

In a space, an object has at most one record per author. Each author's record sits at the same collection and record key in their own repo; that record is the author's **overlay**. An overlay holds only the registers its author has written, so someone who has only ticked a to-do has an overlay with just `status`.

### 5.2 Registers and clocks

- A register is one top-level property. Values with several fields (`status`, `schedule`, `placement`) are single registers, so their fields always change together.
- Each extension (§4.10) is a register one level down. For extension `x` the value is `ext[x]` and the clock is `clock.ext[x]`, and that's what `o[r]` and `o.clock[r]` mean below when `r` is an extension. `ext` and `clock.ext` only hold extensions. They aren't registers themselves.
- `clock[name]` is a TID recording when this author last wrote that register.
- A clock entry with no matching property means the author cleared the register at that time (removed the deadline, say).
- A property with no clock entry is malformed, and readers ignore it.

Writers use TIDs as a hybrid logical clock. A writer MUST choose a clock strictly greater than every clock it has seen for that register on that object:

```
nextClock(seen) = makeTid( max(nowMicros(), timestampMicros(seen) + 1), deviceClockId )
```

This keeps causality even when device clocks are skewed: an edit made after seeing another edit always wins over it. Only truly concurrent edits are decided by wall-clock time.

### 5.3 Merge

```
merge(overlays):                 # every valid overlay for one (space, collection, id)
  if no overlay has createdAt: the object does not exist (yet); skip it
  result.createdAt = earliest createdAt
  result.deleted   = the deleted value with the earliest .at, if any overlay has one
  for each register r named in any overlay's clock or clock.ext:
    winner = the overlay with the greatest (clock[r], authorDid)    # both compared as strings
    result[r] = winner[r]        # absent if the winner cleared it
```

Registers are compared and replaced whole; nothing merges inside one. The merge is commutative, associative and idempotent, so every reader ends up with the same object whatever order it saw the writes in.

Example, with clocks shortened to `t1 < t2 < t3`:

```
alice  item/3mfa = { createdAt, title: "Ship v2", status: {state: open},  clock: {title: t1, status: t1} }
bob    item/3mfa = { status: {state: completed, by: bob},                  clock: {status: t2} }
# Alice renames it before her app has seen Bob's tick:
alice  item/3mfa = { createdAt, title: "Ship v2.0", status: {state: open}, clock: {title: t3, status: t1} }

merged           = { title: "Ship v2.0" (alice t3), status: completed (bob t2) }
```

Bob's tick survives Alice's later save because she never touched the `status` register. With whole-record last-writer-wins, it would have been lost.

### 5.4 Writing

- **Changing a register.** Compute `nextClock`, set the property (or remove it, to clear) and its clock entry in your own overlay, and write the whole overlay with `putRecord` or `applyWrites`. Only the entries you changed get new clocks.
- **Preserving unknown fields.** When rewriting your own overlay, a client MUST keep every property and clock entry it doesn't understand, including other apps' entries in `ext` and `clock.ext` (§4.10). Otherwise one app silently erases another app's newer fields.
- **Creating.** Write an overlay with `createdAt` and the initial registers, all with fresh clocks.
- **Batching.** Related changes SHOULD go in one `applyWrites` call (at most 200 writes, §8.6), such as completing a project and its remaining to-dos, or copying a repeating template's checklist (§7).
- **Racing your own devices.** An overlay is replaced whole, and space writes have no compare-and-swap. `putRecord` and `applyWrites` take no `swapRecord` or `swapCommit`. The only checks are that a `#create` fails if the record exists and an `#update` fails if it doesn't. Two of your devices editing the same object at the same moment can overwrite each other. To keep this rare and recoverable:
  1. before flushing, a client SHOULD be caught up on its own repo in that space and merge the latest copy of its own overlay into what it writes;
  2. a client MUST keep each change in its outbox until sync shows that register at its clock or newer. If sync shows an older clock, the write was lost to a race, and the client writes it again.
- **Deleting records.** Clients MUST NOT delete overlay records, except to replace them with tombstones (§5.6) or by an authority clearing a space.

### 5.5 Validation

Validate each overlay against its lexicon. A register that fails validation is dropped on its own, as if it had no clock entry. An overlay that fails as a whole is ignored. A client MUST NOT crash or stop syncing because another member wrote bad data.

### 5.6 Trash, delete and move

- **Trash** is reversible. Set `trashed: true`; set it back to `false` to restore. Trashing a project hides everything under it (§6.3) without writing to the children.
- **Delete** is permanent. Write `deleted: { at }`. Once any overlay has a tombstone, the object is gone. Nothing undeletes it; use the trash for undo. A client that sees a tombstone SHOULD replace its own overlay for that object with a minimal tombstone `{ deleted, clock: {} }`, as background work (§8.6). That frees space and keeps the tombstone on more than one repo. Tombstone records MUST NOT be deleted.
- **Move to another space**, for example sharing an existing area. Records can't move between spaces, so the client:
  1. copies the object and all its descendants into the destination space, with every register (extensions included), keeping ids and `createdAt`, with fresh clocks;
  2. tombstones the originals with `deleted.movedTo` pointing at the copies;
  3. rewrites the user's own plans that point at the moved objects.

  A big move can mean thousands of writes. They go through the outbox at the pace the write budget allows (§8.6), while the replica shows the result at once. Clients that come across a plan or link to a moved object SHOULD follow `movedTo`.

### 5.7 Adoption

When a writer is removed from a space, readers drop their repo, and with it every register where their write was winning. To-dos they created disappear, and to-dos they ticked come back. Adoption prevents that: another member copies the departing member's values, with their original clocks, into their own overlays. Because the clocks are identical, the merged result doesn't change.

Adoption only needs two repos, the departing member's and the adopter's own:

```
adopt(departed, me):
  for each record d of departed's (from the local replica):
    mine = my overlay with the same collection and rkey, or {}
    for each register r in d.clock or d.clock.ext:
      if mine.clock[r] is missing or d.clock[r] > mine.clock[r]:
        mine[r] = d[r] (absent if d cleared it); mine.clock[r] = d.clock[r]
    mine.createdAt = the earlier of the two; mine.deleted = the earlier of the two
    if mine changed: write it
```

Copying a value that was already losing changes nothing, because it still loses.

Who adopts:

- **Whoever removes the member.** An attodo client MUST adopt before it removes someone from a group, or takes `write` away from one of their roles (§3.3).
- **Everyone else, as a fallback.** Removals usually happen in a groups app that knows nothing about to-dos, or in an app that crashes halfway. So when a client sees a writer removed (§8.4), it SHOULD:
  1. keep that writer's records in its replica and views;
  2. wait a random delay of up to 6 hours, then sync;
  3. copy only the registers where dropping the departed repo would still change the merged result;
  4. then drop the records.

  Whichever client goes first does the work, and the rest find nothing left to copy. This is best effort: a client can only copy what its replica holds.

A client MAY also adopt ahead of time. For example, a client with a group session can keep a complete copy of every object in the group's own repo, which outlives any one member. That protects against accounts that vanish without warning, and makes a cold sync of the space a read of one repo. *(Unverified: that a grant's `permissions` can let the group write these collections.)*

### 5.8 Repair rules

Concurrent edits can produce references that don't fit together. Readers resolve them as follows, without writing anything:

| Situation | Resolution |
| --- | --- |
| to-do has both `area` and `project` | project wins |
| to-do's `heading` belongs to a different project | ignore the heading |
| reference to an object that doesn't exist (not synced yet, or never created) | treat the reference as absent |
| reference to a deleted or trashed parent | the child is treated as deleted or trashed too |
| checklist item whose to-do doesn't exist | hidden |
| tag parent cycle | drop the parent link of the tag with the greatest id in the cycle |

## 6. Views

These rules decide which list an item appears in, so the same to-do shows up in Today in every app. List membership is MUST. Ordering is SHOULD.

### 6.1 Effective schedule

For viewer V and object O:

1. If O is in a shared space and V has a plan for O with a `schedule`, use that.
2. Otherwise, if O has a `schedule`, use it.
3. Otherwise, if O is a loose to-do in the personal space, `{ start: inbox }`.
4. Otherwise, `{ start: anytime }`.

If the effective schedule has a `date`, the date decides the list and `start` is ignored. When the date arrives, nothing needs to be written: the item simply appears in Today. (Clients don't rewrite `start` when the date arrives, because every member's client would write the same change at once.)

### 6.2 Relevance

Every object in the personal space is relevant to its owner. A to-do in a shared space is relevant to V if V is one of its assignees, or if it has no assignees and V's `include` setting for it is `all`. The `include` setting comes from V's plan for the to-do's project, else its area, else the space, and defaults to `all`. With `none`, the to-dos still appear in the project's own list, just not in V's Today, Upcoming, Anytime or Someday.

### 6.3 Active

A to-do or project is **active** if it exists and is not deleted, not trashed, `open`, and not a repeat template, and none of its project, heading or area is deleted, trashed, completed, canceled or archived.

### 6.4 Lists

| List | Contains (active and relevant items unless stated) | Order |
| --- | --- | --- |
| Inbox | personal-space to-dos with effective start `inbox` and no date | position |
| Today | to-dos and projects with date ≤ today, plus those with deadline ≤ today unless `plan.deadlineDismissed` equals the deadline. "This Evening" is the subset with `evening: true`. | `plan.todayPosition`, then date, then position |
| Upcoming | date > today, deadline > today, and unmaterialized future occurrences of repeat templates (§7) | date |
| Anytime | date ≤ today, or no date with start `anytime`, excluding to-dos in projects whose effective start is `someday` | by area and project |
| Someday | projects and loose to-dos with no date and start `someday` | position |
| Logbook | completed or canceled to-dos and projects, plus the contents of completed projects and archived headings, not deleted or trashed | `status.at`, newest first |
| Trash | trashed and not deleted | |

A project appears in Today, Upcoming or Someday according to its own effective schedule.

## 7. Repeating to-dos

A **template** is a to-do or project with a `repeat` register. Templates are never listed. Upcoming shows their future occurrences, and each occurrence becomes an **instance** when it comes due.

- **Rule.** `repeat.rule` is an RFC 5545 RRULE value limited to `FREQ`, `INTERVAL`, `BYDAY` (with ordinals such as `2TU` or `-1FR`), `BYMONTHDAY` (`-1` is the last day), `BYMONTH`, `BYSETPOS`, `COUNT` and date-form `UNTIL`. That covers repeats every N days, weeks, months or years, on chosen weekdays, on the nth or last weekday of a month, and on the last day of a month. RRULE libraries exist for every target language.
- **Modes.** In `schedule` mode, occurrences follow the rule from `anchor`. In `afterCompletion` mode, the first occurrence is `anchor`, and each later one is FREQ × INTERVAL after the local date the previous instance was completed.
- **Materializing.** On or after occurrence date D (viewer's local date), any client with write access that finds no instance for D creates it:
  - id `{templateId}-{YYYYMMDD}`;
  - `title`, `notes`, `tags`, `placement` and `assignees` copied from the template;
  - `schedule = { start: anytime, date: D }`, `instanceOf = { template, date: D }`;
  - `deadline = D + deadlineOffsetDays`, if an offset is set;
  - each template checklist item copied as `{itemId}-{YYYYMMDD}`, open;
  - nothing else, including extensions (§4.10).

  Write it all in one `applyWrites`. Because ids are deterministic, two clients materializing the same occurrence produce overlays of the same objects, which merge. A client SHOULD only materialize the most recent due occurrence that has no instance, so that a week with no client running doesn't produce a pile of stale instances. Paused templates produce nothing.
- **Editing.** Editing an instance never changes the template. Editing the template only affects instances materialized afterwards.
- **Personal settings.** A plan on a template (reminder, personal tags) applies to each instance that has no plan of its own.

## 8. Sync engine

An attodo app talks only to atproto (§1). With no sync server to lean on, the engine is designed around what atproto hosts offer and what they limit: who serves which data, what a web page is allowed to call, and how many writes an account gets.

### 8.1 Layers

```
┌────────────────────────────── app ──────────────────────────────┐
│ views (§6)                                edits → outbox (§8.5) │
├────────────────── merged objects (§5.3, pure) ──────────────────┤
├────── replica: (space, author, collection, rkey) → record ──────┤
├───────────── transport: atproto hosts only (§8.2) ──────────────┤
└─────────────────────────────────────────────────────────────────┘
```

Merge and views are pure functions of the replica. They are specified exactly so that implementations in different languages can share test vectors. Everything stateful is in the replica, the cursors and the outbox.

The replica is the app's source of truth. Views read it, edits apply to it first, and the network only fills it and drains the outbox, so an app works the same offline as on.

### 8.2 Only atproto

Every request an app makes goes to one of these:

| Host | Found from | Calls | Auth |
| --- | --- | --- | --- |
| the user's PDS | the user's DID document | `space.createSpace` (personal space and inbox), `listSpaces`, `applyWrites`, and `listRepoOps` and `listRecords` on the user's own repos, `getDelegationToken`, service auth for the `org.atgrp` calls | OAuth |
| each space's host | the authority's DID document (`#atproto_pds`): a group host for shared and group spaces, the user's own PDS for their inbox | `space.authorizeSpaceSync`, `listWriters` | a delegation token, then the space credential |
| each group's host | the group's DID document (`#atproto_pds`) | `org.atgrp.requestJoin`, `cancelJoinRequest`, `leaveGroup`; with a group session, `space.createSpace`, `updateSpace`, `applyWrites` as the group, and the group-management calls of §3.3 | service auth from the user's PDS, or OAuth for a group session |
| each writer's PDS | the writer's DID document (a group host, for records the group writes) | `space.listRepoOps`, `listRecords` | the space credential and a request signature (§8.7) |
| identity | DNS, `plc.directory`, `did:web` hosts | resolving handles, DIDs and lexicons (§3.1, §4.10) | none |

- An app MUST NOT depend on any other service: no app server, AppView, relay, Jetstream, push service or proxy. A feature that would need one is done on the device, or not at all.
- A group host counts as atproto here. It is the PDS of a group account, run by whoever the group chose rather than by an app's developer, and every app uses the same one. If it goes away, the group's lists stop syncing until the group moves to another host, just as a member's own records do when their PDS goes away.
- Each writer's records come straight from that writer's PDS. Nothing aggregates them, so a poll of a shared space costs one `listWriters`, plus one `listRepoOps` for each writer who changed something.
- Apps SHOULD bundle the attodo lexicons. They resolve only extension lexicons at run time (§4.10), and cache them.
- **Browsers** run the same engine, straight from the page. Everything it needs is in WebCrypto: P-256 ECDSA for the credential key and request signatures, and P-256 ECDH, HKDF-SHA256 and HMAC-SHA256 for response MACs (§8.7). The credential key SHOULD be a non-extractable `CryptoKey` held in memory. The reference PDS answers cross-origin requests from any origin, accepts the space headers, and lets pages read the MAC and rate-limit headers on its responses (checked December 2026). attodo expects every PDS and group host to do the same. One that doesn't has a bug to report to its implementer; it is not a reason to add a proxy. *(Unverified: that the reference group host does, including the OAuth endpoints for group sessions.)*
- **Signing in.** Browser apps are public OAuth clients whose client metadata is a static JSON file, so signing in needs no server either.

### 8.3 Persisted state

- **spaces:** ref, type, whether the user is the authority, the last space revision seen (`spaceRev`).
- **writers:** per space and writer, the writer's PDS, last `repoRev`, and commit `data` digest.
- **replica:** every record of every writer, keyed by (space, author, collection, rkey), with its CID.
- **outbox:** the user's pending overlay writes, per space, each marked as an edit by the user or as background work (§8.6).
- **budget:** per host, the rate-limit headers last seen (§8.6).
- **cache:** DID → PDS endpoint and keys, from the DID document.

Space credentials live in memory only.

### 8.4 Pull

```
pullSpace(s):
  if s is the personal space:
    pullRepo(s, me, auth = OAuth)           # one writer: you
    return
  ensureCredential(s)                       # §8.7
  cursor = s.spaceRev
  if cursor is more than 72h old: cursor = none    # the space host may have garbage-collected the writer index
  for each page of listWriters(space: s, cursor):
    for entry in page.repos:                # ordered by spaceRev
      if entry is repoRemoved: set that author's records aside for adoption, then drop them (§5.7)
      else if entry.repoRev > writers[s, entry.repo].repoRev: pullRepo(s, entry.repo)
      s.spaceRev = entry.spaceRev

pullRepo(s, did):
  host = pdsOf(did)
  if no known repoRev: return fullResync(s, did)
  for each page of listRepoOps(space: s, repo: did, since: repoRev) at host:
    on InvalidCursor: return fullResync(s, did)
    for op in page.ops (in order):
      op.cid is null → delete the record from the replica
      otherwise      → upsert op.value  (value is omitted if the record changed again later; a later op carries it)
  store commit.rev and commit.data; SHOULD verify the digest against the replica (proposal 0016)
  re-merge every object whose records changed

fullResync(s, did):
  replace the replica for (s, did) with listRecords(space: s, repo: did), paging through all collections
```

The user's own repo in a shared space comes back through `listWriters` like everyone else's. That is how a client sees its other devices' writes and confirms its own (§5.4).

### 8.5 Push

```
edit(object, register, value):
  apply to own overlay in the replica (optimistic), re-merge, update views
  enqueue (space, collection, rkey) in the outbox as an edit

flush(space):                     # a few seconds after the last edit, or when the app goes to the background (§8.6)
  catch up on own repo in that space (cheap: one listRepoOps)
  writes = queued overlays, merged with the latest copy of each from own repo (§5.4)
  for each batch of at most 200 writes, edits before background work:
    applyWrites(space, repo: me, batch) on own PDS with OAuth
      #create for overlays never written before, #update otherwise
      RecordAlreadyExists / RecordNotFound → refresh own repo and retry
      429 → stop, and flush again after Retry-After (§8.6)
      network or 5xx → retry with backoff
      validation error → drop the write and tell the user
  keep entries until pull sees them confirmed (§5.4)
```

### 8.6 Write budget

PDSes limit how much each account writes, and with no server to absorb a burst, the engine has to stay within that limit. On the reference PDS, space writes have a budget of their own, separate from public repo writes and shared by all of an account's spaces and apps: 5,000 points an hour and 35,000 a day. A create costs 3 points, an update 2 and a delete 1, so an hour allows about 1,600 new records or 2,500 changed ones. Hosts report what is left in `RateLimit-Limit`, `RateLimit-Remaining`, `RateLimit-Reset` and `RateLimit-Policy` headers, and answer 429 with `Retry-After` once it is spent. Each `applyWrites` call takes at most 200 writes, and a record is at most 1 MiB. *(Unverified: the limits on PDSes other than the reference implementation.)*

A client:

1. **Coalesces.** The outbox holds one entry per object, so a flush writes each overlay once, however many edits it carries. A client SHOULD flush a few seconds after the last edit, not on every keystroke, and at once when the app goes to the background or quits.
2. **Batches.** One `applyWrites` per space per flush, in batches of at most 200.
3. **Puts edits first.** Writes the app makes on its own are background work: materializing repeats (§7), copying tombstones (§5.6), adoption (§5.7), imports and moves. A client SHOULD hold background work back when `RateLimit-Remaining` runs low, so that the user's own edits keep going through.
4. **Paces bulk work.** Imports and moves MUST go through the outbox, paced against the budget and resumable after a restart. The replica shows the result at once; only the upload takes time. Importing 2,000 to-dos with 3,000 checklist items costs 15,000 points, about three hours of budget.
5. **Backs off.** On a 429, it waits for `Retry-After` and keeps everything in the outbox. Every app the user runs draws on the same budget, so a client MUST NOT retry sooner than the host asks.

### 8.7 Credentials

Reading other members' repos needs a space credential, which only the space host issues:

```
ensureCredential(s):
  if cached and expiry > now + 60s: return
  key   = new P-256 key pair
  token = getDelegationToken(space: s)                  # own PDS, OAuth; single-use, ~60s
  { credential } = authorizeSpaceSync(space: s,
                     credentialKey: didKey(key),
                     delegationToken: token)            # at the space host
  cache { credential, key, expiry }                    # default 10 min, max 60
```

The space host is the authority DID's `#atproto_pds`, which for a shared space is the group's host. Each read sent to a writer's PDS carries `Authorization: Atproto-Space-Credential <credential>`, an `Atproto-Space-Audience` header, and an RFC 9421 HTTP message signature made with `key`. To authenticate the commit and records it gets back, the client asks for a MAC with an `Accept-Signature` header, keyed by ECDH between a fresh key and the writer's `#atproto_kem` key, and the PDS returns the MAC in the response headers. Details are in proposal 0016.

Clients don't pass `authorizeSpaceSync`'s `notify` endpoint, because receiving it needs a server (§8.8), or a `clientAttestation`, because making one needs a confidential OAuth client with a server-held key.

`AccountNotAuthorized` or `SpaceDeleted` means the user lost access. The client stops syncing the space, keeps the local copy read-only, and tells the user.

### 8.8 When to sync

Nothing pushes to an app, so every app polls:

- **When.** On launch, on focus, after a flush, and on a timer: around 30 s in the foreground, and every few minutes in the background where the platform allows it. A poll is one `listWriters` per joined shared space and per group's members space (for new lists and changes to the roster), one own-repo check for the personal space, one `listWriters` on the user's inbox (for invitations), and one `authorizeSpaceSync` per group with a pending join request (§3.3). Nothing else is fetched unless something changed.
- **Notifications.** `authorizeSpaceSync`'s `notify` registration and `jetstream-spaces` both need a server to receive them, so apps don't rely on them. A client that happens to run on a server MAY use them as a cue to poll sooner. It MUST NOT apply records from a notification or a stream; it fetches them from the writer's PDS (§8.4).
- **Closed apps.** While no page is open, a browser app can't sync or fire reminders, and there is no server to do either for it. Native apps schedule reminders (§4.9) as local notifications from the replica, so they fire offline (§12).

### 8.9 Conformance levels

| Level | Implements | Example |
| --- | --- | --- |
| Reader | §3.3 discovery, §5.3 merge, §5.5, §6 views, §8.2 only atproto, §8.4 pull, §8.7 credentials | a CLI that prints Today |
| Writer | + §5.2 clocks, §5.4 writing, §5.6, §8.5 push, §8.6 write budget | a single-user app |
| Full | + §7 repeats, §3.2–3.3 sharing through groups, §5.7 adoption | a full to-do app |

## 9. Interoperability checklist

A conforming writer MUST:

1. write a clock entry for every register it writes, using the rule in §5.2;
2. preserve unknown properties and clock entries when rewriting its own overlays (§5.4);
3. never delete overlay records except to tombstone them (§5.6);
4. use deterministic ids for plans (§4.9) and repeat instances (§7);
5. not set `plan.schedule` for personal-space objects (§4.9);
6. create shared spaces only under groups, with `org.atgrp.policy`, and never use a policy that needs a server outside atproto (§3.1, §3.2);
7. adopt before removing someone from a group or taking `write` away from one of their roles (§5.7);
8. name its own extensions with NSIDs it controls, and write another app's extension only as that extension's lexicon describes (§4.10);
9. stay within the write budget, putting the user's edits first and never retrying sooner than the host asks (§8.6).

A conforming reader MUST talk only to atproto hosts (§8.2), tolerate invalid data from other members (§5.5), apply the repair rules (§5.8) and view rules (§6), and validate any extension before using it (§4.10).

## 10. Versioning

- Lexicons evolve under atproto's rules: add optional properties and new `knownValues`, never change a meaning. A breaking change gets a new NSID.
- A new register is a new property plus a new clock entry. Older clients carry it through untouched (§5.4).
- A new collection requires republishing the space types that hold it, with the longer `collections` list. Older clients ignore collections they don't know.
- Extensions (§4.10) follow the same rules under their own NSIDs. An extension that many apps adopt is a candidate for a core register in a later draft.
- This document is versioned with the repo. Each lexicon change is listed in its changelog.

## 11. Security and privacy

- **Not encrypted.** Spaces control access; they don't hide data from the infrastructure. Each member's PDS operator and the group host's operator can read records. Don't put secrets in notes.
- **Every writer is equal.** Membership decides who may read or write a space. Among writers, though, anyone can change any register of any object, and the merge gives them the same power as the creator (§12).
- **Plans stay private.** They live in your personal space, so your schedule, reminders, Today order and personal tags are never visible to other members.
- **Extensions are as visible as their record.** An app's extension on a shared object can be read by every member and every app they use. Per-person data goes on plans, and secrets go nowhere (§4.10).
- **URIs are visible.** A space URI exposes the group's DID and the skey. Use TIDs, not descriptive names, as skeys. Knowing a space URI, or the group's handle, grants nothing without membership.
- **Members see the group.** Members can usually read the group's roster, roles and space index (§3.2). The index shows how many lists a group has, including ones a member can't read, but not what they're called: titles live inside each list (§3.4). Join requests are kept privately by the group host, for those who manage the group's members.
- **Bad data from members.** Records from other members are untrusted input: enforce lexicon limits and never execute or auto-open anything in them.

## 12. Open questions

Each has a working answer in the draft. All are open to change.

1. **Sharing with one person.** Every pair of people who share a list needs a group, which is a new account on a group host. A memberspace would be lighter, but it would bring back a second way to share, with its own discovery, invitations and requests. *Draft: groups only (§3.2).*
2. **Who can create lists.** By default only a group's admins can create spaces, so in most groups a member can add to existing lists but can't start a new one. An app that creates a group for sharing could give the `member` role permission to create `at.todos.sharedSpace` spaces and write their `spaceInfo`. *Draft: leave it to the group's admins.*
3. **Pending join requests on other devices.** `org.atgrp.requestJoin` writes nothing to the user's repo, so only the device that asked knows to check whether the user was admitted. *Draft: that device checks; the user's other apps find the group once it writes the confirmation (§3.3).*
4. **Shared vs personal When.** The draft keeps When on the object (shared), with a personal override in plans. The alternative is When always personal, which is simpler to explain for teams but makes single-user apps write two records per scheduled to-do. *Draft: shared plus override.*
5. **Tags and assignees as sets.** Both are whole-value registers, so two people adding different tags at the same moment means one addition is lost. Add-wins sets would fix that but complicate the lexicons. *Draft: whole-value.*
6. **Notes.** Whole-value, so concurrent edits to one note lose one side. A text CRDT (Yjs, Automerge, Loro) stored as bytes would fix it, at real cost to simple clients. *Draft: whole-value.*
7. **Roles inside a space.** A group gives each role read or write on a space, and nothing finer. Should attodo have finer rules, such as which roles can delete or rename? The group host can't enforce them, because members write to their own repos. Clients could only ignore writes from members whose roles lack them, using the roles the group publishes. *Draft: none.*
8. **Repeat backfill.** Only the latest due occurrence gets materialized. Is that right for schedule-mode repeats such as a daily habit? *Draft: latest only.*
9. **Reminders without a server.** A browser app can't fire reminders while it's closed. Web Push would need a server to send them, and attodo has none. Is that acceptable, or should the spec point people to native apps for reminders? *Draft: each app fires reminders from its own replica; browser apps only while open (§8.8).*
10. **Tombstone collection.** Tombstones are kept forever. Fine for to-do volumes, but worth revisiting.
11. **Shared Today ordering.** Today order is personal. Should a shared project's own order be the default when you have no `todayPosition`? *Draft: date, then position.*
12. **Where extensions live.** The draft gives each record an `ext` property, declared in attodo's own lexicons, so apps never add undeclared fields to attodo's records. The alternative is a generic `at.todos.extension` collection in both space types, with one record per object and app. That would keep app data out of core records, but it adds a record type to sync and merge, and it loses the register machinery (adoption, moves, preservation) that `ext` entries get for free. *Draft: `ext` (§4.10).*
13. **Joining new lists automatically.** When a group gets a new list you can read, should apps join it straight away or ask first? *Draft: show it as available and ask (§3.3).*

## References

- Atproto spaces guide: https://atproto.com/guides/spaces, and spaces data: https://atproto.com/guides/spaces-data, and space sync: https://atproto.com/guides/space-sync
- Permissioned data proposal 0016: https://github.com/bluesky-social/proposals/tree/main/0016-permissioned-data
- Space lexicons: https://github.com/bluesky-social/atproto/tree/main/lexicons/com/atproto/space
- Atmosphere Groups spec: https://www.atmospheregroups.org/spec/, and its lexicons: https://www.atmospheregroups.org/spec/lexicons/
- Reference group host: https://github.com/bluesky-social/group-host
- RFC 5545 §3.3.10 (RRULE), RFC 9421 (HTTP message signatures)
