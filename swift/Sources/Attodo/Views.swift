import Foundation

/// The collections of objects (SPEC §4).
public enum ObjectCollection: String, Codable, Hashable, Sendable, CaseIterable {
    case area = "at.todos.area"
    case project = "at.todos.project"
    case heading = "at.todos.heading"
    case item = "at.todos.item"
    case checklistItem = "at.todos.checklistItem"
    case tag = "at.todos.tag"
}

/// A to-do, a project or another object. `space` is a space reference
/// (`at:space/<did>/<type>/<key>`), `collection` an NSID (`at.todos.item`,
/// see ``ObjectCollection``).
public struct ObjectRef: Codable, Hashable, Sendable {
    public var space: String
    public var collection: String
    public var id: String

    public init(space: String, collection: String, id: String) {
        self.space = space
        self.collection = collection
        self.id = id
    }
}

/// An object's or a plan's registers, as its record holds them (SPEC §4):
/// `title`, `deadline`, `placement`… `ext` holds app extensions by NSID
/// (§4.10). Check one against its lexicon before using it, since any app can
/// write it. Numbers are integers.
public typealias Fields = [String: JSONValue]

/// Where an object is, as ids in its space. References that don't hold (a
/// project that doesn't exist, a heading of another project) are left out,
/// which an object's `placement` field doesn't do (SPEC §5.8).
public struct Place: Codable, Hashable, Sendable {
    /// Its area; for a to-do in a project, the project's.
    public var area: String?
    public var project: String?
    public var heading: String?
    /// A checklist item's to-do.
    public var item: String?
    /// A tag's parent.
    public var parent: String?
}

/// An object, merged from every member's copy.
public struct ObjectInfo: Codable, Hashable, Sendable, Identifiable {
    public var object: ObjectRef
    public var createdAt: String
    /// Its registers. One nobody has set isn't here.
    public var fields: Fields
    public var place: Place
    /// Trashed, or in something that is.
    public var trashed: Bool
    /// For a to-do or a project: open, and not in anything trashed, closed
    /// or archived (SPEC §6.3).
    public var active: Bool

    public var id: ObjectRef { object }
    public var title: String? { fields["title"]?.stringValue }
}

/// What a plan is about (SPEC §4.9): an object, or a whole space.
public enum PlanSubject: Hashable, Sendable, Encodable {
    case object(ObjectRef)
    case space(String)

    public func encode(to encoder: Encoder) throws {
        switch self {
        case .object(let o): try o.encode(to: encoder)
        case .space(let s): try ["space": s].encode(to: encoder)
        }
    }
}

/// The state of a to-do, a project or a checklist item.
public enum TodoState: String, Codable, Hashable, Sendable, CaseIterable {
    case open
    case completed
    case canceled
}

/// An object in a list, with the date (`YYYY-MM-DD`) that placed it there,
/// if any.
public struct Listed: Codable, Hashable, Sendable {
    public var object: ObjectRef
    public var date: String?

    public init(object: ObjectRef, date: String? = nil) {
        self.object = object
        self.date = date
    }
}

/// The lists of SPEC §6, for one user on one day. `today` includes
/// `evening`, the subset scheduled for this evening. `upcoming` has each
/// repeat template once, with the date of its next occurrence.
public struct Lists: Codable, Hashable, Sendable {
    public var inbox: [Listed]
    public var today: [Listed]
    public var evening: [Listed]
    public var upcoming: [Listed]
    public var anytime: [Listed]
    public var someday: [Listed]
    public var logbook: [Listed]
    public var trash: [Listed]
}

/// What a list shows for one to-do or project.
public struct Row: Codable, Hashable, Sendable, Identifiable {
    public var object: ObjectRef
    public var title: String
    public var notes: String?
    /// A ``TodoState``, or one a later version of the spec adds.
    public var state: String
    /// The date that placed it in the list, or else its scheduled date.
    public var date: String?
    public var deadline: String?
    public var evening: Bool
    public var trashed: Bool
    /// Its project's title.
    public var project: String?
    /// Its area's title, or its project's area's.
    public var area: String?
    /// The titles of its tags, then of those the user's plan adds.
    public var tags: [String]
    /// DIDs.
    public var assignees: [String]
    /// The user's reminder: `HH:MM`, on `date`.
    public var reminder: String?
    /// A repeat template (SPEC §7), which can't be completed or scheduled:
    /// its instances can.
    public var repeats: Bool
    /// The list's title, for a to-do in a shared list.
    public var spaceTitle: String?

    public var id: ObjectRef { object }
    /// Whether it is still to do.
    public var isOpen: Bool { state == "open" }
}

/// A personal space (one per account, only its owner) or a shared one (a
/// list that belongs to an Atmosphere Group).
public enum SpaceKind: String, Codable, Hashable, Sendable {
    case personal
    case shared
}

/// Where a new to-do goes, or when to do one (SPEC §6.1). In a shared list,
/// `inbox` means `anytime`: only the personal space has an Inbox.
public enum When: String, Codable, Hashable, Sendable, CaseIterable {
    case inbox
    case today
    case evening
    case tomorrow
    case anytime
    case someday
}

/// A space this device syncs.
public struct SpaceInfo: Codable, Hashable, Sendable {
    public var space: String
    public var kind: SpaceKind
    /// "Personal", a shared list's title, or else its key.
    public var title: String
    /// The user lost access: what was synced is kept, but can't be edited.
    public var readOnly: Bool
    /// A shared list the user added to their apps (``Device/joinList(_:now:)``).
    public var joined: Bool
    /// The space host dropped the user from its writers, so the others don't
    /// see their changes. Their next write puts them back, if they may write.
    public var unlisted: Bool
}

/// A problem: a stable name (`Transport:Network`, `AccessLost:SpaceDeleted`,
/// `Pull:Gap`…) and a description.
public struct Problem: Codable, Hashable, Sendable {
    public var name: String
    public var message: String
}

/// What one sync of a space did. Nothing in it needs handling: it's for
/// showing.
public struct SyncReport: Codable, Hashable, Sendable {
    public var pull: Pull
    public var flush: Flush

    public struct Pull: Codable, Hashable, Sendable {
        /// The repos read.
        public var pulled: [String]
        /// Repos re-read from a verified snapshot, and why.
        public var resynced: [Resynced]
        /// Repos that couldn't be read this time. They're tried again on
        /// the next sync.
        public var failed: [Failed]
    }

    public struct Resynced: Codable, Hashable, Sendable {
        public var repo: String
        public var reason: Problem
    }

    public struct Failed: Codable, Hashable, Sendable {
        public var repo: String
        public var error: Problem
    }

    public struct Flush: Codable, Hashable, Sendable {
        /// How many records were written.
        public var written: Int
        /// Writes the host refused (SPEC §8.5): dropped, and kept for the
        /// user to see (``Device/rejected(in:)``).
        public var rejected: [Rejected]
        /// Records too large to write: they stay unsent.
        public var oversized: [RecordPath]
        /// Background writes held back to keep the rate-limit reserve for
        /// the user's edits.
        public var deferred: Int
        /// Why the flush stopped early, if it did. Unsent changes go next
        /// time.
        public var stopped: Problem?
    }

    public struct Rejected: Codable, Hashable, Sendable {
        public var path: RecordPath
        public var error: String
        /// The title of what was refused, if it has one.
        public var title: String?
    }
}

/// The user's local date, `YYYY-MM-DD`, as the engine takes it: the day
/// `date` falls on in `timeZone`, in the Gregorian calendar whatever the
/// user's calendar is. "Today" is always the viewer's own date (SPEC §4.2).
public func localDate(_ date: Date = Date(), in timeZone: TimeZone = .current) -> String {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = timeZone
    let d = calendar.dateComponents([.year, .month, .day], from: date)
    return String(format: "%04d-%02d-%02d", d.year ?? 0, d.month ?? 0, d.day ?? 0)
}

/// The offset from UTC in `timeZone` now, east positive.
func utcOffsetMinutes(_ timeZone: TimeZone) -> Int {
    timeZone.secondsFromGMT() / 60
}

/// Epoch microseconds, the engine's time.
func micros(_ date: Date) -> Int64 {
    Int64((date.timeIntervalSince1970 * 1_000_000).rounded(.down))
}
