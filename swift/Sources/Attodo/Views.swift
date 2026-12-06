import Foundation

/// A to-do or project. `space` is a space reference
/// (`at:space/<did>/<type>/<key>`), `collection` an NSID (`at.todos.item`).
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
/// `evening`, the subset scheduled for this evening.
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
    /// `open`, `completed` or `canceled`.
    public var state: String
    /// The date that placed it in the list, or else its scheduled date.
    public var date: String?
    public var deadline: String?
    public var evening: Bool
    public var trashed: Bool
    /// Its project's title.
    public var project: String?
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
        /// Writes the host refused (SPEC §8.5): dropped, and kept on the
        /// device for the user to see.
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

/// Epoch microseconds, the engine's time.
func micros(_ date: Date) -> Int64 {
    Int64((date.timeIntervalSince1970 * 1_000_000).rounded(.down))
}
