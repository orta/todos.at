import CAttodo
import Foundation

/// One device's replica of the user's spaces: the attodo sync engine.
///
/// Every app on the engine (in Rust, JavaScript or here) means the same by
/// "complete" or "today", and shows the same in each list. Edits apply at
/// once, offline too, and are sent on the next ``sync(_:over:now:)``.
///
/// A `Device` can be used from any thread or task: the library behind it
/// holds a lock per device, so calls run one at a time. A sync doesn't hold
/// it while it waits on the network, so the app can read and edit the
/// device while a sync runs. One sync per device runs at a time.
///
/// Keep the device between runs with ``toJSON()`` and ``init(saved:)``. It
/// holds the user's unsent changes, so save it after edits and syncs.
public final class Device: @unchecked Sendable {
    // Sendable: the library locks each device, so its methods may be called
    // from any thread, and the handle itself never changes.
    private let handle: OpaquePointer

    /// The account's DID.
    public let me: String
    /// This install's TID clock id (0–1023).
    public let clockId: UInt16

    /// A new device for the account `me` (a DID). `clockId` and `seed` are
    /// chosen at random, once per install; they're saved with the device.
    public convenience init(
        me: String, clockId: UInt16 = .random(in: 0..<1024), seed: UInt64 = .random(in: .min ... .max)
    ) throws {
        var out: OpaquePointer?
        try nothing(attodo_device_new(me, clockId, seed, &out))
        try self.init(opened: out)
    }

    /// A device that ``toJSON()`` saved, read back exactly or not at all.
    public convenience init(saved: Data) throws {
        var out: OpaquePointer?
        try nothing(attodo_device_load(String(decoding: saved, as: UTF8.self), &out))
        try self.init(opened: out)
    }

    private init(opened: OpaquePointer?) throws {
        guard let opened else { throw AttodoError.invalidResponse("no device") }
        do {
            me = try required(attodo_device_call(opened, "me", nil), as: String.self)
            clockId = try required(attodo_device_call(opened, "clockId", nil), as: UInt16.self)
        } catch {
            attodo_device_free(opened)
            throw error
        }
        handle = opened
    }

    deinit {
        attodo_device_free(handle)
    }

    private func call<V: Decodable>(_ method: String, _ args: Args = Args(), as type: V.Type) throws -> V? {
        try value(attodo_device_call(handle, method, try args.text), as: type)
    }

    private func call(_ method: String, _ args: Args) throws {
        try nothing(attodo_device_call(handle, method, try args.text))
    }

    // MARK: - Saving

    /// The device's state, to keep between runs: JSON, to store as it is.
    public func toJSON() throws -> Data {
        try JSON.data(try call("toJson", as: JSONValue.self) ?? .null)
    }

    // MARK: - Spaces

    /// Starts syncing a space; nothing if it's already synced. Find the
    /// user's spaces with `com.atproto.space.listSpaces` (SPEC §3.3).
    public func addSpace(_ space: String, kind: SpaceKind) throws {
        try call("addSpace", Args(["space": space, "kind": kind]))
    }

    /// The personal space, once it has been added.
    public func personalSpace() throws -> String? {
        try call("personalSpace", as: String.self)
    }

    /// Every space this device syncs.
    public func spaces() throws -> [SpaceInfo] {
        try call("spaces", as: [SpaceInfo].self) ?? []
    }

    /// "Personal", a shared list's title, or else its key.
    public func spaceTitle(_ space: String) throws -> String {
        try call("spaceTitle", Args(["space": space]), as: String.self) ?? space
    }

    /// How many of the user's records have changes not yet on the hosts.
    public func pending() throws -> Int {
        try call("pending", as: Int.self) ?? 0
    }

    // MARK: - Reading

    /// The lists (SPEC §6) on `today`, the user's local date (``localDate(_:in:)``).
    public func lists(today: String) throws -> Lists {
        guard let lists = try call("lists", Args(["today": today]), as: Lists.self) else {
            throw AttodoError.invalidResponse("no lists")
        }
        return lists
    }

    /// Every active to-do and project of one space, projects first, each in
    /// its order: a shared list's own list.
    public func spaceList(_ space: String) throws -> [Listed] {
        try call("spaceList", Args(["space": space]), as: [Listed].self) ?? []
    }

    /// What a list shows for each of `listed`, read in one pass.
    public func rows(_ listed: [Listed], today: String) throws -> [Row] {
        try call("rows", Args(["listed": listed, "today": today]), as: [Row].self) ?? []
    }

    // MARK: - Editing

    /// Adds a to-do, with a fresh id from this device's clock. `inbox` only
    /// means something in the personal space; in a shared list a to-do
    /// starts `anytime`.
    @discardableResult
    public func addTodo(_ title: String, in space: String, when: When, today: String, now: Date = Date()) throws -> ObjectRef {
        let args = Args(["space": space, "title": title, "when": when, "today": today, "nowMicros": micros(now)])
        guard let made = try call("addTodo", args, as: ObjectRef.self) else { throw AttodoError.invalidResponse("no to-do") }
        return made
    }

    public func setTitle(_ object: ObjectRef, to title: String, now: Date = Date()) throws {
        try call("setTitle", Args(["object": object, "title": title, "nowMicros": micros(now)]))
    }

    /// Sets the notes; empty notes clear them.
    public func setNotes(_ object: ObjectRef, to notes: String, now: Date = Date()) throws {
        try call("setNotes", Args(["object": object, "notes": notes, "nowMicros": micros(now)]))
    }

    /// Completes an open to-do, or reopens a closed one.
    public func toggleDone(_ object: ObjectRef, now: Date = Date()) throws {
        try call("toggleDone", Args(["object": object, "nowMicros": micros(now)]))
    }

    /// When to do something (SPEC §6.1): its own schedule in the personal
    /// space; in a shared list, the user's private plan for it (§4.9), which
    /// the others don't see.
    public func schedule(_ object: ObjectRef, _ when: When, today: String, now: Date = Date()) throws {
        try call("schedule", Args(["object": object, "when": when, "today": today, "nowMicros": micros(now)]))
    }

    /// Moves to the Trash, or (`trashed: false`) puts back.
    public func trash(_ object: ObjectRef, _ trashed: Bool = true, now: Date = Date()) throws {
        try call("trash", Args(["object": object, "trashed": trashed, "nowMicros": micros(now)]))
    }

    /// Deletes for good (SPEC §5.6): every app stops showing it.
    public func deleteForever(_ object: ObjectRef, now: Date = Date()) throws {
        try call("deleteForever", Args(["object": object, "nowMicros": micros(now)]))
    }

    // MARK: - Syncing

    /// Whether a sync of this device is running.
    public var isSyncing: Bool {
        (try? call("syncing", as: Bool.self)) ?? false
    }

    /// Syncs one space: pulls every writer's changes, then sends the user's,
    /// asking `transport` for each request in turn.
    ///
    /// Throws an ``AttodoError`` named `SyncFailure` only if the space
    /// couldn't be synced at all (offline, rate limited, access lost);
    /// problems with a single repo or a refused write are in the report.
    /// Edits made while it runs apply at once and are kept.
    ///
    /// Cancelling the task ends the sync at its next request, throwing
    /// `CancellationError`. Nothing is lost: unsent changes go next time.
    public func sync(_ space: String, over transport: any Transport, now: Date = Date()) async throws -> SyncReport {
        var step = try required(attodo_sync_start(handle, space, UInt64(max(0, micros(now)))), as: Step.self)
        do {
            while let request = step.request {
                try Task.checkCancellation()
                let answer = await request.answer(from: transport)
                try Task.checkCancellation()
                step = try required(attodo_sync_resume(handle, answer), as: Step.self)
            }
        } catch let e as AttodoError where e.name != "InvalidResponse" {
            // The library ended the sync.
            throw e
        } catch {
            // This sync is still running in the library: end it.
            attodo_sync_cancel(handle)
            throw error
        }
        guard let report = step.report else { throw AttodoError.invalidResponse("a step with neither a request nor a report") }
        return report
    }
}

/// A step of a sync: a request for a host, or the report at its end.
private struct Step: Decodable {
    var request: Request?
    var report: SyncReport?
}
