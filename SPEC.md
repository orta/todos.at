# attodo: interoperable to-dos on atproto spaces

**Status:** Draft 1, 2026-12-06. Nothing here is stable. [Changes from draft 0](#changes-from-draft-0) are listed at the end.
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

The personal space is found with `listSpaces(spaceType: at.todos.personalSpace, spaceDid: <the user's DID>)`. Without `spaceDid`, the listing covers every authority's personal spaces, which needs `authority=*` for the type in the scope, and the personal space scopes (§3.5) don't have it, so the PDS refuses with `ScopeMissingError`. `listSpaces` returns spaces the account owns or has written to. So a group appears once the user has written their `confirmation` in its members space, and a list appears once they've joined it. *(Unverified: that the reference PDS lists a group's members space after a member writes a confirmation there.)* A client watches its groups' members spaces on each poll, so new lists show up on their own (§8.8).

**Joining a list.** Being able to read a list doesn't add it to your apps. To add it, the client writes `at.todos.join` (rkey `self`) into the user's own repo in the space. Having written to the space makes it show up in `listSpaces` for every app and device the user has.

**Invitations.** A group invites someone by writing an `org.atgrp.invite` record into the invitee's `org.atgrp.inbox`. Every user hosts their own inbox with `publicWrite` set, so any group can write an invitation there but only the user can read it. A client that lets people accept invitations:

1. creates the user's inbox if it doesn't exist (`com.atproto.space.createSpace` with `spaceType: org.atgrp.inbox`, `skey: self`, and a `com.atproto.memberspace.policy` with `publicWrite: true` and no members), treating `SpaceAlreadyExists` as success;
2. checks it for invitations on each poll (§8.8), and shows each one with the group's name and picture from its `meta` space;
3. accepts an invitation by calling `org.atgrp.requestJoin` at the group's host with the invitation's URI. It then writes the user's `org.atgrp.confirmation` (rkey `self`) into the user's own repo in the group's members space, and carries on as in `discover`.

Someone without an inbox can't be invited. Give them the group's handle instead, so they can ask to join.

**Asking to join.** Apps MAY accept a group's handle or a pasted `at:space/…` URI wherever they offer to add a list. If the user isn't in the group, the client offers "Ask to join", which calls `org.atgrp.requestJoin` with an optional message. The answer is `admitted`, or `pending` until an admin decides. While a request is pending, the client tries `authorizeSpaceSync` on the group's members space on each poll. That succeeds once the user is admitted. The client then writes the confirmation and carries on as in `discover`. `org.atgrp.cancelJoinRequest` withdraws a request, and a client MAY stop checking after 30 days.

**Managing the group.** Inviting people, answering join requests (`org.atgrp.listJoinRequests`, `org.atgrp.denyJoinRequest`, and writing a `membership` to admit someone), roles and moderation all follow the Atmosphere Groups spec. A client MAY offer them. A client that creates a group for sharing SHOULD at least offer inviting people to it (§3.2). Changes made in any app apply here, because access comes from the group.

**Leaving.** To leave a list, delete your `join` record. To leave the group, call `org.atgrp.leaveGroup` and delete your confirmation. That takes you out of all of the group's spaces. A leaving member SHOULD NOT call `clearRecords`, because their overlays may hold the winning values for other people's work (§5.7).

**Losing access.** Removing someone from a group, or taking `write` away from one of their roles, removes them from the writer set of the group's spaces. A client that does either MUST adopt first (§5.7). Groups apps that know nothing about to-dos won't, so the other members' fallback adoption is what normally catches it. A joined space the user can no longer read fails `authorizeSpaceSync` with `AccountNotAuthorized`. The client shows it as "no longer shared with you" and stops syncing it, but asks again now and then (§8.7).

**Being removed and re-added.** When the space host lists a `repoRemoved` entry for the user's own repo, the client marks the space as unlisted, and does nothing else. The space stays writable, and the client tells the user that their changes aren't reaching the other members. `removeWriter` adds an account back on its next authorized write. So if the group still lets the user write (they were re-added, or given `write` back), their next write lists them again. If it lets them read but not write, the space stays unlisted. If it doesn't let them read either, the space host refuses their reads, and the space is lost as above. Treating one's own removal as losing write access would leave a re-added member read-only for good, since nothing tells them they were re-added.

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

A register whose value is invalid is dropped (§5.5), which changes the merge, so every implementation must accept exactly the same values:

- A **local date** is ten ASCII characters, `YYYY-MM-DD`, naming a day that exists in the proleptic Gregorian calendar. `2026-02-29` is invalid.
- A **local time** is five ASCII characters, `HH:MM`, from `00:00` to `23:59`.
- A **datetime** is valid exactly when `@atproto/syntax`'s `isDatetimeString` accepts it. That includes its use of JavaScript's `Date`: a day past the end of a month rolls over (`2024-02-30` is 1 March), leap seconds are rejected, digits beyond milliseconds are ignored, and the instant must fall in years 0000–9999.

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

Plans use the same register and clock rules as objects, but have no `createdAt` or `deleted`. `subject` is fixed at creation.

**Plan record keys** are derived from the subject so every device and app finds the same record:

```
subjectKey = space                               (plan for a space)
           | space + " " + collection + " " + id (plan for an object)
rkey       = first 32 hex characters of sha256(utf8(subjectKey)), lowercase
```

A plan at any other record key is ignored, so importers MUST write plans at the derived key.

**Removing a plan.** To remove a plan, clear every register it holds (§5.2). A plan with every register cleared means the same as no plan. A client MUST NOT delete a plan record while its subject exists. Another of the user's devices may still hold the old plan in its high-water copy (§5.4). If the plan is set again before that device sees the record gone, the device joins the old registers back in and writes them. A cleared register can't come back that way, because its clear has the newer clock.

Once the subject is deleted (§5.6), or its space is, the subject can't come back. A client MAY then delete the plan record as background work (§8.6). If a device that hasn't seen the subject's deletion writes the plan again, the next client to notice deletes it again.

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

This keeps causality even when device clocks are skewed: an edit made after seeing another edit always wins over it. Only truly concurrent edits are decided by wall-clock time. If no TID is greater than `seen`, the register can't be written again. The client MUST NOT write it, and SHOULD tell the user (§11).

### 5.3 Merge

```
merge(overlays):                 # every valid overlay for one (space, collection, id)
  if no overlay has createdAt: the object does not exist (yet); skip it
  result.createdAt = the earliest createdAt
  result.deleted   = the earliest deleted, if any overlay has one
  if result.deleted: return result     # a deleted object has no registers
  for each register r named in any overlay's clock or clock.ext:
    winner = the greatest entry for r, in the register order below
    result[r] = the winner's value     # absent if the winner cleared it
```

An **entry** is what one overlay holds for one register: a clock, and either a value or a clear. The **register order** compares entries by clock (TIDs compare as strings), then, for equal clocks, by value. A clear is lowest. Two values compare by their DRISL encodings (atproto's deterministic DAG-CBOR), bytewise. DRISL gives each value exactly one encoding, so two entries compare equal only when they are the same entry. "The greatest entry" therefore doesn't depend on who holds it, or on the order the overlays arrived in.

The winner must not depend on who holds an entry, because adoption (§5.7) copies one author's entries into another's overlay. Equal clocks also happen more often than it seems. `nextClock` bumps a lagging device to `seen + 1`, so two devices that saw the same clock pick the same timestamp. A user's devices also share one DID, so a tie-break by author couldn't separate them.

Datetimes have a total order too, because different strings can name the same instant (`…T11:00:00+01:00` and `…T10:00:00Z`). `createdAt` values compare by instant, in milliseconds as JavaScript's `Date` reads them (§4.2), then as strings. Deletions compare by `at` in the same way, then by the DRISL encoding of the whole `deleted` value, so two deletions at one instant with different `movedTo` still have an earliest.

A deleted object is only its `createdAt` and `deleted`. Deletion is permanent (§5.6), and minimal tombstones carry no clocks. Merging registers would make a deleted object's registers depend on which copies of its tombstone survive.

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

- **Changing a register.** Compute `nextClock`, set the property (or remove it, to clear) and its clock entry in your own overlay, and write the whole overlay with `putRecord` or `applyWrites`. Only the entries you changed get new clocks. A client MUST NOT write a value that fails validation (§5.5): other readers would drop it, and a host that validates records refuses the whole overlay.
- **Creating.** Write an overlay with `createdAt` and the initial registers, all with fresh clocks.
- **Batching.** Related changes SHOULD go in one `applyWrites` call (at most 200 writes, §8.6), such as completing a project and its remaining to-dos, or copying a repeating template's checklist (§7).
- **Racing your own devices.** An overlay is replaced whole, and space writes have no compare-and-swap. `putRecord` and `applyWrites` take no `swapRecord` or `swapCommit`. The only checks are that a `#create` fails if the record exists and an `#update` fails if it doesn't. So two of your devices can each write a version of the same overlay that lacks the other's change, and the later write erases the earlier one from the server. A client MUST NOT forget a change once the server has confirmed it. Device A's write is confirmed; then device B, which prepared its write before it saw A's, writes over it. Neither device still has A's change, so it is lost for good. Instead:
  1. For each of the user's own records (overlays and plans), a client keeps a **high-water copy**: the join of every version of that record it has written or pulled. The join takes, for each register, the greater entry in the register order (§5.3); the earliest `createdAt`; and the earliest `deleted`, in which case the join is the minimal tombstone (§5.6).
  2. A record is **dirty** while the server's copy isn't its high-water copy, and a flush writes the high-water copy (§8.5). When a pull shows a register older than the copy, because another device's racing write erased it, the record is dirty again and is written again.
  3. Before flushing, a client SHOULD catch up on its own repo in that space, so that its writes carry what its other devices wrote.

  The join is commutative, associative and idempotent, so every device's copy converges on the join of everything any device wrote. The cost is one local record per object the user has written. A client MAY drop the high-water copy of a record the server no longer has (a plan another device deleted, or a space its authority cleared), unless the copy holds changes the server never had.
- **Preserving unknown fields.** When rewriting your own overlay, a client MUST keep every property and clock entry it doesn't understand. That includes other apps' entries in `ext` and `clock.ext` (§4.10), and an `ext`, `clock` or `clock.ext` that isn't the object the lexicon says it is. Otherwise one app silently erases another app's newer fields. The high-water copy keeps them too, but it must not stop another app from *changing* them. So when a client takes the server's copy of its own record into the high-water copy, it **rebases**: registers, `createdAt` and `deleted` join as above, and everything else comes from the server's copy. The client never writes those parts itself, so the server's copy is the newest it has seen.
- **Deleting records.** Clients MUST NOT delete overlay records, except to replace them with tombstones (§5.6) or by an authority clearing a space. Plans are removed by clearing them (§4.9).

### 5.5 Validation

Validate each overlay against its lexicon. A register that fails validation is dropped on its own, as if it had no clock entry. An overlay that fails as a whole is ignored. A client MUST NOT crash or stop syncing because another member wrote bad data.

Because a dropped register changes the merge, every implementation must accept and reject exactly the same overlays and values:

- **The whole overlay** fails if it isn't an object, its `$type` isn't its collection, its `clock` is missing or isn't an object, or, for a plan, its `subject` isn't a valid object reference.
- **`createdAt` and `deleted`** that fail are dropped on their own. They aren't registers.
- **Clock entries.** An entry in `clock` that isn't a valid TID, or that names a property that is never a register (`$type`, `createdAt`, `deleted`, `clock`, `ext`, and a plan's `subject`), is ignored. So is an entry in `clock.ext` whose key isn't a valid NSID or whose clock isn't a valid TID. A `clock.ext` that isn't an object holds no extensions. If `ext` isn't an object, every extension in `clock.ext` reads as cleared.
- **Values.** Registers the lexicon declares are checked against it. Registers it doesn't declare, which come from a newer draft, are kept as they are, and so are extension values: only an app that knows an extension can check it (§4.10). Objects in the lexicons are open, so unknown properties inside them are allowed.
- **Strings.** `maxLength` counts UTF-8 bytes. Readers don't check `maxGraphemes`. Grapheme segmentation changes between Unicode versions, so two readers could disagree on whether a value is valid. Some Indic conjuncts, for example, are one grapheme since Unicode 15.1 and two before, so a tag `shortcut` (at most one grapheme) could be valid for one reader and dropped by another. `maxGraphemes` is a limit for writers' editors, which SHOULD respect it.
- **Formats.** Local dates, local times and datetimes are as in §4.2. An object reference has both `collection` and `id`, or neither.
- **JSON.** Records are read as `@atproto/lex-json` reads them. A number is an integer if JavaScript reads it as a safe integer, so `1.0` and `1e3` are integers. A number beyond ±(2^53 − 1) can't be encoded, and a record holding one fails verification (§8.4). A well-formed `$bytes` or `$link` object is bytes or a link, as there, and a malformed one is an ordinary object.
- **Depth.** A record nested more than 32 levels deep, counting the record itself as level 1, is invalid as a whole. atproto sets no limit, and a JavaScript reader would accept what a reader with a fixed stack can't. A reader still counts such a record's CID when it verifies the writer's commit (§8.4), so one deep record doesn't stop the rest of that writer's records from syncing.

### 5.6 Trash, delete and move

- **Trash** is reversible. Set `trashed: true`; set it back to `false` to restore. Trashing a project hides everything under it (§6.3) without writing to the children.
- **Delete** is permanent. Write `deleted: { at }`. Once any overlay has a tombstone, the object is gone. Nothing undeletes it; use the trash for undo. A client that sees a tombstone SHOULD replace its own overlay for that object with a minimal tombstone `{ createdAt, deleted, clock: {} }`, as background work (§8.6). That frees space and keeps the tombstone on more than one repo. The minimal tombstone keeps `createdAt` if the overlay had one. Only the creator's overlay has `createdAt`, and an object without one doesn't exist (§5.3). Without it, the object would stop existing instead of being deleted, and the repair rules (§5.8) would bring a deleted project's to-dos back as loose to-dos. Tombstone records MUST NOT be deleted.
- **Move to another space**, for example sharing an existing area. Records can't move between spaces, so the client:
  1. copies the object and all its descendants into the destination space, with every register (extensions included), keeping ids and `createdAt`, with fresh clocks;
  2. tombstones the originals with `deleted.movedTo` pointing at the copies;
  3. rewrites the user's own plans that point at the moved objects: it writes plans for the copies, at their own derived keys, and MAY then delete the old ones, whose subjects are now deleted (§4.9).

  A big move can mean thousands of writes. They go through the outbox at the pace the write budget allows (§8.6), while the replica shows the result at once. Clients that come across a plan or link to a moved object SHOULD follow `movedTo`.

  The copies and the tombstones are in different repos, so they can't be written together. A client MUST NOT send the tombstones until every copy has been accepted. Until then the other members see both, which is better than neither. If a copy is refused, the client keeps the original.

  Some things can't be copied as they are:
  - **Ids.** An id already deleted in the destination can't be used again, as when something moves away and back. That copy gets a fresh id, and whatever refers to it in the move is changed to match.
  - **Tags** are ids of the space's own tags. Moving from the personal space to a shared list, they go on the user's plan for the copy, so they stay private. Between shared lists, or from one to the personal space, each becomes the destination's tag with the same title, made if there is none. Tags on the user's plan become the copy's own in the personal space.
  - **Schedule.** Moving into the personal space, the plan's `schedule`, if there is one, becomes the object's own, and a loose to-do with no schedule gets `anytime`, so that it doesn't land in the Inbox. Moving into a shared list, `inbox` becomes `anytime`.
  - **Repeats** (§7). A template takes along its open instances that are still where it is. If its latest instance stays behind, the client also writes a tombstone in the destination at the id that instance would have there. Otherwise the copied template would make that occurrence again.

### 5.7 Adoption

When a writer is removed from a space, readers drop their repo, and with it every register where their write was winning. To-dos they created disappear, and to-dos they ticked come back. Adoption prevents that: another member copies the departing member's entries, with their original clocks, into their own overlays. The register order doesn't depend on who holds an entry (§5.3), so a copied entry wins exactly where the original did, and the merged result doesn't change.

```
adopt(departed, me):
  for each record d of departed's (from the local replica):
    mine   = my overlay with the same collection and rkey, or {}
    others = every other overlay of that object the replica holds, mine included
    for each register r in d.clock or d.clock.ext:
      if d's entry for r is greater than every entry for r in others (§5.3):
        mine[r] = d[r] (absent if d cleared it); mine.clock[r] = d.clock[r]
    if d.createdAt is earlier than every createdAt in others: mine.createdAt = d.createdAt
    if d.deleted is earlier than every deleted in others: mine = the minimal tombstone with d.deleted (§5.6)
    if mine changed: write it
```

Each register is decided on its own, not by comparing merged objects. An object whose creator's repo the adopter hasn't pulled yet doesn't exist for the adopter (§5.3). Its merge would look the same with or without the departed writer, but their entries matter once the object appears. An entry that later turns out to be beaten changes nothing, because it loses just as the original would have. An entry that someone else already holds survives the departure, so it isn't copied.

An adopter SHOULD NOT copy an entry whose clock is more than a day ahead of its own clock. That way, removing a member who froze a register (§11) also frees it.

Who adopts:

- **Whoever removes the member.** An attodo client MUST adopt before it removes someone from a group, or takes `write` away from one of their roles (§3.3).
- **Everyone else, as a fallback.** Removals usually happen in a groups app that knows nothing about to-dos, or in an app that crashes halfway. So when a client sees a writer removed (§8.4), it SHOULD:
  1. keep that writer's records in its replica and views;
  2. wait a random delay of up to 6 hours, then sync;
  3. adopt, as above, which copies only what another member hasn't already;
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

Every object in the personal space is relevant to its owner. A to-do in a shared space is relevant to V if V is one of its assignees, or if it has no assignees and V's `include` setting for it is `all`. The `include` setting comes from V's plan for the to-do's project, else its area, else the space, and defaults to `all`. With `none`, the to-dos still appear in the project's own list, just not in V's Today, Upcoming, Anytime or Someday. A project in a shared space has no assignees. It is relevant unless V's `include` setting for it (from V's plan for the project, else its area, else the space) is `none`.

Relevance applies to every list in §6.4, Logbook and Trash included. A completed shared to-do assigned to someone else is in their Logbook, not V's.

### 6.3 Active

A to-do or project is **active** if it exists and is not deleted, not trashed, `open`, and not a repeat template, and none of its project, heading or area is deleted, trashed, completed, canceled or archived.

### 6.4 Lists

| List | Contains (active and relevant items unless stated) | Order |
| --- | --- | --- |
| Inbox | personal-space to-dos with effective start `inbox` and no date | position |
| Today | to-dos and projects with date ≤ today, plus those with deadline ≤ today unless `plan.deadlineDismissed` equals the deadline. "This Evening" is the subset with `evening: true`. | `plan.todayPosition`, then date, then position |
| Upcoming | date > today, deadline > today, and unmaterialized future occurrences of repeat templates (§7), at least the next one of each | date |
| Anytime | date ≤ today, or no date with start `anytime`, excluding to-dos in projects whose effective start is `someday` | by area and project |
| Someday | projects and loose to-dos with no date and start `someday` | position |
| Logbook | completed or canceled to-dos and projects, plus the contents of completed projects and archived headings, not deleted or trashed | `status.at`, newest first |
| Trash | trashed and not deleted | |

A project appears in Today, Upcoming or Someday according to its own effective schedule.

Some items are in fewer lists than a reader might expect:

- A to-do with start `someday` and no date that sits inside an area, or inside a project, is in neither Anytime nor Someday. It shows only in its area's or project's own list. The same goes for an `anytime` to-do inside a project whose effective start is `someday`: the project is in Someday, and the to-do shows inside it.
- Trash lists objects that are trashed themselves. The children of a trashed project are treated as trashed (§5.8) but aren't listed in Trash on their own; they show inside the project.

## 7. Repeating to-dos

A **template** is a to-do or project with a `repeat` register. Templates are never listed. Upcoming shows their future occurrences, and each occurrence becomes an **instance** when it comes due.

- **Rule.** `repeat.rule` is an RFC 5545 RRULE value limited to `FREQ`, `INTERVAL`, `BYDAY` (with ordinals such as `2TU` or `-1FR`), `BYMONTHDAY` (`-1` is the last day), `BYMONTH`, `BYSETPOS`, `COUNT` and date-form `UNTIL`. That covers repeats every N days, weeks, months or years, on chosen weekdays, on the nth or last weekday of a month, and on the last day of a month. RRULE libraries exist for every target language. Weeks start on Monday. A template whose rule a client can't follow has no occurrences in that client.
- **Modes.** In `schedule` mode, occurrences follow the rule from `anchor`. In `afterCompletion` mode, the first occurrence is `anchor`, and each later one is FREQ × INTERVAL after the local date the previous instance was completed or canceled, or after its own date if it was closed early. A month after 31 January is the last day of February. A deleted instance counts as closed at `deleted.at`. One that is open holds up the next, even in the trash.
- **Materializing.** On or after occurrence date D (viewer's local date), any client with write access that finds no instance for D creates it:
  - id `{templateId}-{YYYYMMDD}`;
  - `title`, `notes`, `tags`, `placement` and `assignees` copied from the template;
  - `schedule = { start: anytime, date: D }`, `instanceOf = { template, date: D }`;
  - `deadline = D + deadlineOffsetDays`, if an offset is set;
  - each template checklist item copied as `{itemId}-{YYYYMMDD}`, open;
  - nothing else, including extensions (§4.10).

  Write it all in one `applyWrites`. Because ids are deterministic, two clients materializing the same occurrence produce overlays of the same objects, which merge. The registers' clocks have the time 00:00 UTC on the day before D, which is before D begins in any time zone. With the current time, a client that had been offline could materialize an occurrence late and undo edits already made to it. A client SHOULD only materialize the most recent due occurrence that has no instance, so that a week with no client running doesn't produce a pile of stale instances. Paused templates produce nothing.
- **Editing.** Editing an instance never changes the template. Editing the template only affects instances materialized afterwards.
- **Personal settings.** The `reminder` and `tags` of a plan on a template apply to each instance, register by register, unless the instance's own plan has ever set that register. Clearing a reminder on one instance turns it off for that one only.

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
| each writer's PDS | the writer's DID document (a group host, for records the group writes) | `space.listRepoOps`, `getRecord`, `listRecords` | the space credential and a request signature (§8.7) |
| identity | DNS, `plc.directory`, `did:web` hosts | resolving handles, DIDs and lexicons (§3.1, §4.10) | none |

- An app MUST NOT depend on any other service: no app server, AppView, relay, Jetstream, push service or proxy. A feature that would need one is done on the device, or not at all.
- A group host counts as atproto here. It is the PDS of a group account, run by whoever the group chose rather than by an app's developer, and every app uses the same one. If it goes away, the group's lists stop syncing until the group moves to another host, just as a member's own records do when their PDS goes away.
- Each writer's records come straight from that writer's PDS. Nothing aggregates them, so a poll of a shared space costs one `listWriters`, plus one `listRepoOps` for each writer who changed something.
- Apps SHOULD bundle the attodo lexicons. They resolve only extension lexicons at run time (§4.10), and cache them.
- **Browsers** run the same engine, straight from the page. Everything it needs is in WebCrypto: P-256 ECDSA for the credential key and request signatures, and P-256 ECDH, HKDF-SHA256 and HMAC-SHA256 for response MACs (§8.7). The credential key SHOULD be a non-extractable `CryptoKey` held in memory. The reference PDS answers cross-origin requests from any origin, accepts the space headers, and lets pages read the MAC and rate-limit headers on its responses (checked December 2026). attodo expects every PDS and group host to do the same. One that doesn't has a bug to report to its implementer; it is not a reason to add a proxy. *(Unverified: that the reference group host does, including the OAuth endpoints for group sessions.)*
- **Signing in.** Browser apps are public OAuth clients whose client metadata is a static JSON file, so signing in needs no server either.

### 8.3 Persisted state

- **spaces:** ref, type, whether the user is the authority, the last space revision seen (`spaceRev`), whether access was lost and when to ask again (§8.7), and whether the user's own repo is unlisted (§3.3).
- **writers:** per space and writer, the writer's PDS; the latest `repoRev` the space host listed (`listedRev`); the `repoRev` synced, with the LtHash state of its records (§8.4); whether the writer was removed, and when to adopt (§5.7); and whether their repo is inactive.
- **replica:** every record of every writer, keyed by (space, author, collection, rkey), with its CID.
- **own copies:** the high-water copy of each of the user's records, per space (§5.4), each marked as holding an edit by the user or only background work (§8.6); `join` records and plans the user is removing; and writes the host rejected, for the user to see (§8.5). The dirty records are the **outbox**.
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
  full = s.spaceRev is none, or more than 72h old  # the space host may have garbage-collected removals
  rev = s.spaceRev; listed = {}
  for each page of listWriters(space: s, cursor: full ? none : s.spaceRev):
    for entry in page.repos:
      listed += entry.repo
      if entry is repoRemoved:
        if entry.repo is me: s.unlisted = true          # nothing else (§3.3)
        else: mark the writer removed (§5.7)
      else:
        w = writers[s, entry.repo]; w.listedRev = max(w.listedRev, entry.repoRev)
        if entry.repo is me: s.unlisted = false
      rev = max(rev, entry.spaceRev)
  s.spaceRev = rev                          # only once the whole listing is read
  if full: mark every known writer that isn't in listed as removed (§5.7)
  for each writer w with w.listedRev > w.syncedRev, or whose repo is inactive:
    pullRepo(s, w)                          # one writer failing doesn't stop the others

pullRepo(s, did):
  host = pdsOf(did)
  if no synced state: return snapshot(s, did)
  records = a copy of the replica for (s, did)
  for each page of listRepoOps(space: s, repo: did, since: syncedRev) at host:
    for op in page.ops (in order):
      check op.prev is the CID records holds; check op.value hashes to op.cid
      op.cid is null → delete the record from records
      otherwise      → upsert op.value (omitted if the record changed again later; a later op carries it)
  fetch with getRecord any value still missing, and check it hashes to its CID
  check the LtHash of records against the last page's commit.data (proposal 0016)
  if any check fails, or on InvalidCursor: return snapshot(s, did)
  replace the replica for (s, did) with records; syncedRev = commit.rev
  re-merge every object whose records changed

snapshot(s, did):
  records = listRecords(space: s, repo: did), paging through all collections, and the latest commit
  check each value hashes to its CID, and the LtHash of records against commit.data
  if a check fails: keep what is held, and report the failure    # retried on the next poll
  replace the replica for (s, did) with records; syncedRev = commit.rev
```

The user's own repo in a shared space comes back through `listWriters` like everyone else's. That is how a client sees its other devices' writes and confirms its own (§5.4). Each pull of the user's own repo rebases the high-water copies onto what it brings back (§5.4).

- **Retrying.** Each writer has two revisions: the latest the space host has listed for it (`listedRev`), and the one the client has synced. A writer is pulled while the listed one is ahead, so a pull that fails (the writer's PDS is down, a credential expired) is tried again on the next poll. `spaceRev` has already moved past the writer's entry, and the host won't list them again until they write again.
- **Removals the host has forgotten.** A host MAY forget `repoRemoved` entries after 72 hours. A client that was away longer lists the writer set in full, and a removed writer is simply missing from it. So after a full listing, every writer the client knew of that wasn't listed has been removed. `spaceRev` moves only once the whole listing has been read. A listing cut short is read again from the same cursor, so an interrupted full listing still finds its removals.
- **Verification.** Commit MACs authenticate the commit (§8.7), and the LtHash ties the records to it. A client SHOULD check records against the commit on both paths, incremental and snapshot. A snapshot is the one path that replaces everything, so skipping the check there would undo it everywhere else. A record that is invalid as a whole (§5.5) still counts towards the LtHash by its CID.
- **Unavailable repos.** `RepoNotFound` means the repo is empty: its records are dropped, but `listedRev` stays, so it is asked for again while the host lists it. `RepoDeactivated`, `RepoTakendown` and `RepoSuspended` mean the account exists but isn't being served for now. The client keeps the records it holds, marks the repo inactive, and tries again on the next poll. Reading such a repo as empty would erase the member's records without adoption, and they wouldn't come back when the account is reactivated until the member wrote again. For the user's own repo, it would also lose unflushed edits.
- **Bounds.** A listing or pull SHOULD take at most a fixed number of pages (1,000, say). A host that keeps paging, or sends an empty page with a cursor, is treated as failing.

### 8.5 Push

```
edit(object, register, value):
  join the change into the high-water copy of own overlay (optimistic), re-merge, update views
  the record is now dirty, and marked as an edit (§8.6)

flush(space):                     # a few seconds after the last edit, or when the app goes to the background (§8.6)
  catch up on own repo in that space (cheap: one listRepoOps), rebasing the high-water copies (§5.4)
  writes = the high-water copy of every dirty record, edits before background work
  cut writes into batches of at most 200 writes that fit the host's request limit (§8.6)
  for each batch:
    if it holds background work: check the budget first (§8.6)
    applyWrites(space, repo: me, batch) on own PDS with OAuth
      #create for records the server doesn't have, #update otherwise, #delete for plans and joins being removed
      RecordAlreadyExists / RecordNotFound → catch up on own repo and start again (a few times at most)
      429 → stop; nothing is written before Retry-After (§8.6)
      a write rejected (below) → set it aside, and send the rest
      anything else (network, 5xx, 401, a 400 that names no write) → stop; everything stays dirty,
        and the next flush tries again, with backoff
  catch up on own repo again, which confirms the writes; records stay dirty until it does (§5.4)
```

**Rejected writes.** Only an error about one record rejects a write: `InvalidRecord`, an `InvalidRequest` whose message names the write by its index (`writes/3/value`), or a request too large for the host. A 400 that names no write isn't about any one record, and treating it as a rejection would throw away every pending edit. When the host doesn't say which write it refused, the client halves the batch and sends each half, until the error names a write or the batch is one write. A batch of more than one write is never rejected whole. For a rejected write, the client keeps what it would have written so the user can see it, and sets the high-water copy back to the server's copy so the rest can sync.

A host that validates records refuses a whole overlay for one invalid register, where readers drop only that register (§5.5). That is why a client MUST NOT write invalid values (§5.4).

### 8.6 Write budget

PDSes limit how much each account writes, and with no server to absorb a burst, the engine has to stay within that limit. On the reference PDS, space writes have a budget of their own, separate from public repo writes and shared by all of an account's spaces and apps: 5,000 points an hour and 35,000 a day. A create costs 3 points, an update 2 and a delete 1, so an hour allows about 1,600 new records or 2,500 changed ones. Hosts report what is left in `RateLimit-Limit`, `RateLimit-Remaining`, `RateLimit-Reset` and `RateLimit-Policy` headers, and answer 429 with `Retry-After` once it is spent. Each `applyWrites` call takes at most 200 writes, and a record is at most 1 MiB of DRISL. The reference PDS also refuses request bodies over 1,000,000 bytes of JSON, and that is usually the limit that binds. *(Unverified: the limits on PDSes other than the reference implementation.)*

A client:

1. **Coalesces.** The outbox holds one entry per object, so a flush writes each overlay once, however many edits it carries. A client SHOULD flush a few seconds after the last edit, not on every keystroke, and at once when the app goes to the background or quits.
2. **Batches.** A flush sends its writes in as few `applyWrites` calls as it can, each with at most 200 writes and a JSON body within the host's limit. An edit that would make a record too large to write, over 1 MiB or too big for a request on its own, is refused when the user makes it.
3. **Puts edits first.** Writes the app makes on its own are background work: materializing repeats (§7), copying tombstones (§5.6), adoption (§5.7), deleting plans (§4.9), imports and moves. Before each `applyWrites` call that carries background work, a client checks the budget: what the host last reported as remaining (or the full limit, once `RateLimit-Reset` has passed), less what this call costs, must leave a reserve for the user's edits (1,000 points, say). Checking once per flush isn't enough, because one flush could spend everything. While the host hasn't reported a budget, background work goes one write per call, so that the response reports it.
4. **Counts what it spends.** Until the host reports again, a client subtracts each call's cost from the last report, including calls the host refused: it charges before it validates.
5. **Paces bulk work.** Imports and moves MUST go through the outbox, paced against the budget and resumable after a restart. The replica shows the result at once; only the upload takes time. Importing 2,000 to-dos with 3,000 checklist items costs 15,000 points, about three hours of budget.
6. **Backs off.** On a 429, it waits for `Retry-After` and keeps everything in the outbox. Every app the user runs draws on the same budget, so a client MUST NOT retry sooner than the host asks.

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

`AccountNotAuthorized` or `SpaceDeleted` from the space host means the user lost access. Only the space host can say so: its `authorizeSpaceSync` and `listWriters`, or, for the personal space, the user's own PDS, which hosts it. The same errors from a writer's PDS mean that writer's pull failed (§8.4), and nothing more. Otherwise one member's misconfigured or hostile PDS could take the space away from everyone who syncs it. When access is lost, the client stops syncing the space, keeps the local copy read-only, and tells the user. It asks the space host again now and then (every hour, say), because a member who is re-added gets access back. If the host answers, the space is restored.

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

1. write a clock entry for every register it writes, using the rule in §5.2, and never write a value that fails validation (§5.4, §5.5);
2. preserve unknown properties and clock entries when rewriting its own overlays, taking them from the server's copy when it rebases (§5.4);
3. keep a high-water copy of each of its own records, and write it again whenever a pull shows the server's copy behind it (§5.4);
4. never delete overlay records except to tombstone them, keeping `createdAt` in minimal tombstones (§5.6), and never delete a plan whose subject still exists (§4.9);
5. use deterministic ids for plans (§4.9) and repeat instances (§7);
6. not set `plan.schedule` for personal-space objects (§4.9);
7. create shared spaces only under groups, with `org.atgrp.policy`, and never use a policy that needs a server outside atproto (§3.1, §3.2);
8. adopt before removing someone from a group or taking `write` away from one of their roles (§5.7);
9. name its own extensions with NSIDs it controls, and write another app's extension only as that extension's lexicon describes (§4.10);
10. stay within the write budget, putting the user's edits first and never retrying sooner than the host asks (§8.6).

A conforming reader MUST talk only to atproto hosts (§8.2), merge with the register and datetime orders of §5.3, accept and reject exactly the values §4.2 and §5.5 describe, tolerate invalid data from other members (§5.5), apply the repair rules (§5.8) and view rules (§6), and validate any extension before using it (§4.10).

## 10. Versioning

- Lexicons evolve under atproto's rules: add optional properties and new `knownValues`, never change a meaning. A breaking change gets a new NSID.
- A new register is a new property plus a new clock entry. Older clients carry it through untouched (§5.4).
- A new collection requires republishing the space types that hold it, with the longer `collections` list. Older clients ignore collections they don't know.
- Extensions (§4.10) follow the same rules under their own NSIDs. An extension that many apps adopt is a candidate for a core register in a later draft.
- This document is versioned with the repo. Each lexicon change is listed in its changelog.

## 11. Security and privacy

- **Not encrypted.** Spaces control access; they don't hide data from the infrastructure. Each member's PDS operator and the group host's operator can read records. Don't put secrets in notes.
- **Every writer is equal.** Membership decides who may read or write a space. Among writers, though, anyone can change any register of any object, and the merge gives them the same power as the creator (§12). Anyone can also delete any object for good (§5.6).
- **Writers choose their clocks.** A member can freeze a register by writing a clock at or next to the top of the TID range, which no `nextClock` can exceed (§5.2). No rule for readers can stop this. A bound relative to the reader's own clock would make the merge depend on who reads it and when. Such a member can already do more harm by deleting objects, so the defence is the same: remove them from the group. Readers then drop their repo, and adopters don't copy far-future clocks (§5.7), so the register is free again. A wrong device clock does no lasting harm: edits made after seeing its clocks are bumped past them (§5.2).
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
14. **Repeating projects.** Materializing a project copies the project's own registers but not its headings and to-dos, so each instance starts empty. Its template's to-dos aren't templates themselves, so they still show in the lists. Copying the contents with derived ids, as for checklists, and hiding what's inside a template would fix both. *Draft: as §7 says.*

## Changes from draft 0

Draft 1 comes from building and checking a reference sync engine against draft 0. [`rust/VERIFICATION.md`](rust/VERIFICATION.md) has the evidence for each change: proofs, model-checking counterexamples and tests.

The first five change which value wins or which values are valid. An app on draft 0 and one on draft 1 can show different values for good, so implementations of draft 0 need updating.

1. **Clock ties are broken by value, not by author** (§5.3). Draft 0's `(clock, authorDid)` made the winner depend on who held an entry, so adoption could change it. It also couldn't separate one user's devices, which share a DID.
2. **Minimal tombstones keep `createdAt`** (§5.6). Without it, a creator's compacted tombstone made the object stop existing instead of being deleted.
3. **`createdAt` and `deleted` have total orders, and a deleted object has no registers** (§5.3).
4. **Validation is pinned down** (§4.2, §5.5): which dates and datetimes exist, how JSON numbers, `$bytes` and `$link` are read, a nesting limit of 32, and readers no longer check `maxGraphemes`.
5. **Plans are cleared, not deleted, while their subject exists, and plans at other record keys are ignored** (§4.9). Deleting a plan and setting it again brought the old registers back from other devices.
6. **High-water copies replace "forget a change once it is confirmed"** (§5.4). Draft 0's outbox lost an edit when two of a user's devices raced. Unknown fields are rebased from the server's copy, so other apps can change them.
7. **Adoption is decided per register** (§5.7). Comparing merged objects missed objects the adopter couldn't see yet. Adopters also skip far-future clocks.
8. **Pulling** (§8.4): writers are pulled while their listed revision is ahead of the synced one; full listings find forgotten removals; snapshots are verified; deactivated, taken-down and suspended repos keep their records; listings and pulls are bounded.
9. **Only errors about one record reject a write** (§8.5).
10. **The write budget** (§8.6): batches fit the request body limit; the reserve for edits is checked before every call; refused calls count.
11. **Only the space host can take a space away, and being removed only unlists the user** (§3.3, §8.7).
12. **Views** (§6.2, §6.4): relevance applies to Logbook and Trash; shared projects are relevant unless `include` is `none`; someday to-dos inside areas and projects, and the children of trashed projects, show only inside their parent.
13. **Clocks** (§5.2, §11): a register whose clock can't be exceeded is reported, not written, and removing the member who froze it frees it.
14. **Moves** (§5.6): tombstones wait for the copies, and what happens to ids, tags, schedules and repeat instances is pinned down.
15. **Repeats** (§7): the clocks of materialized instances, the first day of the week, when the next `afterCompletion` occurrence comes, and how a template's plan applies to its instances.

## References

- Atproto spaces guide: https://atproto.com/guides/spaces, and spaces data: https://atproto.com/guides/spaces-data, and space sync: https://atproto.com/guides/space-sync
- Permissioned data proposal 0016: https://github.com/bluesky-social/proposals/tree/main/0016-permissioned-data
- Space lexicons: https://github.com/bluesky-social/atproto/tree/main/lexicons/com/atproto/space
- Atmosphere Groups spec: https://www.atmospheregroups.org/spec/, and its lexicons: https://www.atmospheregroups.org/spec/lexicons/
- Reference group host: https://github.com/bluesky-social/group-host
- RFC 5545 §3.3.10 (RRULE), RFC 9421 (HTTP message signatures)
