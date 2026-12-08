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

    private func made(_ method: String, _ args: Args) throws -> ObjectRef {
        guard let made = try call(method, args, as: ObjectRef.self) else { throw AttodoError.invalidResponse("no object") }
        return made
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

    /// Stops syncing a space and forgets its records, once the user has left
    /// it, say. Refused (`Unsent`) while it has changes that were never sent,
    /// unless `discardingUnsent`, and while a sync is running.
    public func removeSpace(_ space: String, discardingUnsent: Bool = false) throws {
        try call("removeSpace", Args(["space": space, "discard": discardingUnsent]))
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

    /// Adds a shared list to the user's apps (SPEC §3.3), so that each of
    /// them finds it. Add it to the device first.
    public func joinList(_ space: String, now: Date = Date()) throws {
        try call("joinList", Args(["space": space, "nowMicros": micros(now)]))
    }

    /// Takes a shared list out of the user's apps. Sync it once more, then
    /// ``removeSpace(_:discardingUnsent:)``. What the user wrote there stays.
    public func leaveList(_ space: String) throws {
        try call("leaveList", Args(["space": space]))
    }

    /// Keeps what `did` wrote to a shared list, by copying it into the
    /// user's own records (SPEC §5.7). Call it, and sync, before removing
    /// them from the group. Returns how many records changed.
    @discardableResult
    public func adoptNow(from did: String, in space: String) throws -> Int {
        try call("adoptNow", Args(["space": space, "did": did]), as: Int.self) ?? 0
    }

    /// The user's writes to a space that its host refused, the latest for
    /// each record, until ``dismissRejected(_:in:)``.
    public func rejected(in space: String) throws -> [SyncReport.Rejected] {
        try call("rejected", Args(["space": space]), as: [SyncReport.Rejected].self) ?? []
    }

    /// Forgets a refused write, or without `path` all of the space's.
    public func dismissRejected(_ path: RecordPath? = nil, in space: String) throws {
        try call("dismissRejected", Args(["space": space, "path": path]))
    }

    // MARK: - Reading

    /// The lists (SPEC §6) on `today`, the user's local date (``localDate(_:in:)``).
    /// `timeZone` is the user's, for to-dos that repeat after they're completed.
    public func lists(today: String, timeZone: TimeZone = .current) throws -> Lists {
        guard let lists = try call("lists", Args(["today": today, "utcOffsetMinutes": utcOffsetMinutes(timeZone)]), as: Lists.self) else {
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

    /// An object's registers, and where it is. `nil` if it doesn't exist, or
    /// it or what it's in was deleted. They're what the members share: for
    /// the date a list shows, which the user's plan can change, see
    /// ``rows(_:today:)``.
    public func object(_ object: ObjectRef) throws -> ObjectInfo? {
        try call("object", Args(["object": object]), as: ObjectInfo.self)
    }

    /// Every object of one collection in a space, in order: its areas, say,
    /// or its tags. Completed, trashed and archived ones are included.
    public func objects(_ collection: ObjectCollection, in space: String) throws -> [ObjectInfo] {
        try call("objects", Args(["space": space, "collection": collection]), as: [ObjectInfo].self) ?? []
    }

    /// A to-do's checklist, in order.
    public func checklist(of object: ObjectRef) throws -> [ObjectInfo] {
        try call("checklist", Args(["object": object]), as: [ObjectInfo].self) ?? []
    }

    /// The user's own plan for an object or a space (SPEC §4.9), which nobody
    /// else sees. Empty if there's none.
    public func plan(for subject: PlanSubject) throws -> Fields {
        try call("plan", Args(["subject": subject]), as: Fields.self) ?? [:]
    }

    /// Where an object that was moved to another space is now, for a link to
    /// it. `nil` if it wasn't moved, or was deleted since.
    public func movedTo(_ object: ObjectRef) throws -> ObjectRef? {
        try call("movedTo", Args(["object": object]), as: ObjectRef.self)
    }

    /// Up to `limit` (1000 at most) dates after `day` on which a repeat
    /// template will repeat. `upcoming` has the first. One that repeats after
    /// it's completed has none until its last instance is.
    public func occurrences(of template: ObjectRef, after day: String, limit: Int, timeZone: TimeZone = .current) throws -> [String] {
        let args = Args(["object": template, "after": day, "limit": limit, "utcOffsetMinutes": utcOffsetMinutes(timeZone)])
        return try call("occurrences", args, as: [String].self) ?? []
    }

    /// A `placement.position` between two others (SPEC §4.2), for an order
    /// ``reorder(_:now:)`` doesn't keep, such as shared lists in a sidebar.
    /// Without `before` it's for the start, without `after` for the end.
    public func position(between before: String?, and after: String?) throws -> String {
        try call("positionBetween", Args(["before": before, "after": after]), as: String.self) ?? ""
    }

    // MARK: - Editing

    /// Adds a to-do, with a fresh id from this device's clock. `inbox` only
    /// means something in the personal space; in a shared list a to-do
    /// starts `anytime`.
    @discardableResult
    public func addTodo(_ title: String, in space: String, when: When, today: String, now: Date = Date()) throws -> ObjectRef {
        let args = Args(["space": space, "title": title, "when": when, "today": today, "nowMicros": micros(now)])
        return try made("addTodo", args)
    }

    /// Creates an object of any collection: an area, a project, or a to-do
    /// with more than a title. `id` is for importers and others who need to
    /// choose it (SPEC §4.1); without one it's fresh, from this device's
    /// clock. Creating an object that exists sets these fields on it.
    @discardableResult
    public func create(_ collection: ObjectCollection, in space: String, _ fields: Fields, id: String? = nil, now: Date = Date()) throws -> ObjectRef {
        try made("create", Args(["space": space, "collection": collection, "fields": fields, "id": id, "nowMicros": micros(now)]))
    }

    /// Sets one register of an object, replacing its whole value; `nil`
    /// clears it. `register` is one the object's lexicon declares
    /// (`deadline`, `placement`), or `ext:` and an extension's NSID. In a
    /// shared list every member sees the change: for the user's own layer,
    /// use ``setPlan(_:for:to:now:)``.
    public func set(_ register: String, of object: ObjectRef, to value: JSONValue?, now: Date = Date()) throws {
        try call("set", Args(["object": object, "register": register, "value": value, "nowMicros": micros(now)]))
    }

    /// Sets one register of the user's plan for an object or a space (SPEC
    /// §4.9), as ``set(_:of:to:now:)`` does. Nobody else sees plans.
    /// `schedule` is only for shared to-dos: one in the personal space has
    /// its own.
    public func setPlan(_ register: String, for subject: PlanSubject, to value: JSONValue?, now: Date = Date()) throws {
        try call("setPlan", Args(["subject": subject, "register": register, "value": value, "nowMicros": micros(now)]))
    }

    /// Removes the user's plan for an object or a space.
    public func clearPlan(for subject: PlanSubject, now: Date = Date()) throws {
        try call("clearPlan", Args(["subject": subject, "nowMicros": micros(now)]))
    }

    /// Renames any object.
    public func setTitle(_ object: ObjectRef, to title: String, now: Date = Date()) throws {
        try call("setTitle", Args(["object": object, "title": title, "nowMicros": micros(now)]))
    }

    /// Sets the notes; empty notes clear them.
    public func setNotes(_ object: ObjectRef, to notes: String, now: Date = Date()) throws {
        try call("setNotes", Args(["object": object, "notes": notes, "nowMicros": micros(now)]))
    }

    /// Completes an open to-do, or reopens a closed one, as
    /// ``setState(_:to:now:)`` does.
    public func toggleDone(_ object: ObjectRef, now: Date = Date()) throws {
        try call("toggleDone", Args(["object": object, "nowMicros": micros(now)]))
    }

    /// Opens, completes or cancels a to-do, a project or a checklist item.
    /// Completing or canceling a project does the same to its open to-dos;
    /// reopening it leaves them as they are.
    public func setState(_ object: ObjectRef, to state: TodoState, now: Date = Date()) throws {
        try call("setState", Args(["object": object, "state": state, "nowMicros": micros(now)]))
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

    /// Puts siblings in the order given: the to-dos of a project, say, or a
    /// space's areas. Pass all of them; they're in one space.
    public func reorder(_ objects: [ObjectRef], now: Date = Date()) throws {
        try call("reorder", Args(["objects": objects, "nowMicros": micros(now)]))
    }

    /// Puts the user's Today in the order given, which the others don't see.
    /// Pass the whole list.
    public func reorderToday(_ objects: [ObjectRef], today: String, now: Date = Date()) throws {
        try call("reorderToday", Args(["objects": objects, "today": today, "nowMicros": micros(now)]))
    }

    /// Moves an area, a project or a to-do to another space, with everything
    /// in it, and returns the copy (SPEC §5.6). `placement` says where it
    /// goes there; without one it's loose. Tags of the personal space stay
    /// private: they go on the user's plan. This device shows the move at
    /// once; the others see the original until every copy has been sent.
    @discardableResult
    public func move(_ object: ObjectRef, to space: String, placement: JSONValue? = nil, now: Date = Date()) throws -> ObjectRef {
        try made("moveToSpace", Args(["object": object, "space": space, "placement": placement, "nowMicros": micros(now)]))
    }

    /// Creates the instance of every repeating to-do and project that has
    /// come due by `today` (SPEC §7), and returns the new ones. Call it after
    /// a sync, when the app opens, and when the day changes.
    @discardableResult
    public func materializeRepeats(today: String, now: Date = Date(), timeZone: TimeZone = .current) throws -> [ObjectRef] {
        let args = Args(["today": today, "nowMicros": micros(now), "utcOffsetMinutes": utcOffsetMinutes(timeZone)])
        return try call("materializeRepeats", args, as: [ObjectRef].self) ?? []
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
