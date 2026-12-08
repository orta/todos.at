// The Swift package over the engine's simulated network: two accounts, a
// personal space each and a shared list, through edits, syncs, saving,
// refused edits, failed syncs and cancellation.
import Attodo
import Foundation
import Testing

let alice = "did:plc:alice"
let bob = "did:plc:bob"
let shared = "at:space/did:plc:group/at.todos.sharedSpace/kitchen"
let today = "2026-12-06"
let now = Date(timeIntervalSince1970: 1_796_558_400)

func personal(_ did: String) -> String {
    "at:space/\(did)/at.todos.personalSpace/self"
}

func network() throws -> SimNetwork {
    let net = SimNetwork()
    for did in [alice, bob] { try net.createSpace(personal(did)) }
    try net.createSpace(shared, writers: [alice, bob], readers: [alice, bob])
    return net
}

func joined(_ did: String) throws -> Device {
    let device = try Device(me: did)
    try device.addSpace(personal(did), kind: .personal)
    try device.addSpace(shared, kind: .shared)
    return device
}

func titles(_ device: Device, _ list: KeyPath<Lists, [Listed]>) throws -> [String] {
    try device.rows(device.lists(today: today)[keyPath: list], today: today).map(\.title)
}

/// Lets a test act while a request is out: each call waits at the gate,
/// which reports that it is waiting.
actor Gate {
    private var open = false
    private var waiting: [CheckedContinuation<Void, Never>] = []
    private var arrived = false
    private var watcher: CheckedContinuation<Void, Never>?

    func pass() async {
        arrived = true
        watcher?.resume()
        watcher = nil
        if open { return }
        await withCheckedContinuation { waiting.append($0) }
    }

    /// Returns once a request is waiting.
    func requestIsOut() async {
        if arrived { return }
        await withCheckedContinuation { watcher = $0 }
    }

    func release() {
        open = true
        for w in waiting { w.resume() }
        waiting = []
    }
}

/// The simulated network, answering only once the gate opens.
struct Gated: Transport {
    let inner: SimTransport
    let gate: Gate

    func listWriters(space: String, since: String?, cursor: String?) async throws -> Result<WritersPage, TransportError> {
        await gate.pass()
        return try await inner.listWriters(space: space, since: since, cursor: cursor)
    }

    func listRepoOps(space: String, repo: String, since: String, cursor: String?) async throws -> Result<OpsPage, TransportError> {
        await gate.pass()
        return try await inner.listRepoOps(space: space, repo: repo, since: since, cursor: cursor)
    }

    func getRecord(space: String, repo: String, path: RecordPath) async throws -> Result<RepoRecord?, TransportError> {
        await gate.pass()
        return try await inner.getRecord(space: space, repo: repo, path: path)
    }

    func getSnapshot(space: String, repo: String) async throws -> Result<Snapshot, TransportError> {
        await gate.pass()
        return try await inner.getSnapshot(space: space, repo: repo)
    }

    func applyWrites(space: String, writes: [Write]) async throws -> Result<WriteOk, TransportError> {
        await gate.pass()
        return try await inner.applyWrites(space: space, writes: writes)
    }
}

struct Offline: Error {}

/// A transport whose every call throws: a network error, to the engine.
struct Unreachable: Transport {
    func listWriters(space: String, since: String?, cursor: String?) async throws -> Result<WritersPage, TransportError> { throw Offline() }
    func listRepoOps(space: String, repo: String, since: String, cursor: String?) async throws -> Result<OpsPage, TransportError> { throw Offline() }
    func getRecord(space: String, repo: String, path: RecordPath) async throws -> Result<RepoRecord?, TransportError> { throw Offline() }
    func getSnapshot(space: String, repo: String) async throws -> Result<Snapshot, TransportError> { throw Offline() }
    func applyWrites(space: String, writes: [Write]) async throws -> Result<WriteOk, TransportError> { throw Offline() }
}

@Test func sharesThroughTheSimulatedNetwork() async throws {
    let net = try network()
    let (a, b) = (try joined(alice), try joined(bob))
    let milk = try a.addTodo("Oat milk", in: shared, when: .anytime, today: today)
    try a.addTodo("Call mum", in: personal(alice), when: .today, today: today)
    #expect(try a.pending() == 2)

    for space in [personal(alice), shared] {
        let report = try await a.sync(space, over: net.client(alice))
        #expect(report.flush.written == 1)
        #expect(report.flush.stopped == nil)
    }
    #expect(try a.pending() == 0)

    _ = try await b.sync(shared, over: net.client(bob))
    #expect(try b.rows(b.spaceList(shared), today: today).map(\.title) == ["Oat milk"])
    #expect(try titles(b, \.today).isEmpty, "alice's personal to-do stays hers")
    #expect(try b.spaces().first { $0.space == shared }?.kind == .shared)

    try b.toggleDone(milk)
    _ = try await b.sync(shared, over: net.client(bob))
    _ = try await a.sync(shared, over: net.client(alice))
    #expect(try titles(a, \.logbook) == ["Oat milk"])
    #expect(try titles(a, \.today) == ["Call mum"])
    #expect(try a.rows(a.lists(today: today).logbook, today: today).first?.isOpen == false)
}

@Test func keepsEditsMadeWhileARequestIsOut() async throws {
    let net = try network()
    let (a, b) = (try joined(alice), try joined(bob))
    let gate = Gate()
    let syncing = Task { try await a.sync(shared, over: Gated(inner: net.client(alice), gate: gate)) }

    await gate.requestIsOut()
    #expect(a.isSyncing)
    try a.addTodo("Bread", in: shared, when: .anytime, today: today)
    await gate.release()
    _ = try await syncing.value
    #expect(!a.isSyncing)

    _ = try await a.sync(shared, over: net.client(alice))
    #expect(try a.pending() == 0)
    _ = try await b.sync(shared, over: net.client(bob))
    #expect(try b.rows(b.spaceList(shared), today: today).map(\.title) == ["Bread"])
}

@Test func savesAndLoads() async throws {
    let net = try network()
    let a = try Device(me: alice, clockId: 7, seed: 0x5eed)
    try a.addSpace(personal(alice), kind: .personal)
    try a.addTodo("Unsent", in: personal(alice), when: .today, today: today)

    let saved = try a.toJSON()
    let again = try Device(saved: saved)
    #expect(try again.toJSON() == saved)
    #expect(again.me == alice)
    #expect(again.clockId == 7)
    #expect(try again.personalSpace() == personal(alice))
    #expect(try titles(again, \.today) == ["Unsent"])
    #expect(try again.pending() == 1)
    _ = try await again.sync(personal(alice), over: net.client(alice))
    #expect(try again.pending() == 0)

    #expect(throws: AttodoError.self) { try Device(saved: Data(#"{"format":99}"#.utf8)) }
}

@Test func namesRefusedEdits() throws {
    let a = try joined(alice)
    let gone = ObjectRef(space: shared, collection: "at.todos.item", id: "3mfa2xyzabc22")
    do {
        try a.toggleDone(gone)
        Issue.record("toggled a to-do that doesn't exist")
    } catch let e as AttodoError {
        #expect(e.name == "EditFailure")
        #expect(e.code == "NotFound")
    }
    do {
        try a.addTodo("x", in: personal(bob), when: .today, today: today)
        Issue.record("added to a space the device doesn't sync")
    } catch let e as AttodoError {
        #expect((e.name, e.code) == ("EditFailure", "UnknownSpace"))
    }
    do {
        _ = try a.lists(today: "2026-02-30")
        Issue.record("read the lists of a day that doesn't exist")
    } catch let e as AttodoError {
        #expect(e.name == "InvalidArgument")
    }
    #expect(throws: AttodoError.self) { try Device(me: alice, clockId: 1024) }
}

@Test func worksOnAnyObject() async throws {
    let net = try network()
    let device = try joined(alice)
    let home = personal(alice)
    let trip = try device.create(.project, in: home, ["title": "Trip"], now: now)
    let place: JSONValue = ["project": .string(trip.id)]
    let pack = try device.create(.item, in: home, ["title": "Pack", "placement": place, "ext": ["com.example.effort": 3]], now: now)
    let book = try device.create(.item, in: home, ["title": "Book", "placement": place], id: "import-1", now: now)
    try device.create(.checklistItem, in: home, ["title": "Socks", "placement": ["item": .string(pack.id)]], now: now)
    #expect(book.id == "import-1")
    #expect(try device.checklist(of: pack).map(\.title) == ["Socks"])
    try device.set("deadline", of: pack, to: .string(today), now: now)
    try device.setPlan("reminder", for: .object(pack), to: ["time": "08:00"], now: now)
    #expect(try device.plan(for: .object(pack)) == ["reminder": ["time": "08:00"]])
    let info = try #require(try device.object(pack))
    #expect(info.place.project == trip.id && info.active && !info.trashed)
    #expect(info.fields["ext"]?["com.example.effort"] == 3)
    try device.reorder([book, pack], now: now)
    #expect(try device.objects(.item, in: home).map(\.title) == ["Book", "Pack"])
    try device.reorderToday([pack], today: today, now: now)

    let row = try #require(try device.rows([Listed(object: pack)], today: today).first)
    #expect(row.reminder == "08:00" && row.project == "Trip" && row.tags.isEmpty && !row.repeats)
    try device.setState(trip, to: .canceled, now: now)
    #expect(try device.rows([Listed(object: pack)], today: today).first?.state == "canceled")
    try device.set("deadline", of: pack, to: nil, now: now.addingTimeInterval(1))
    try device.clearPlan(for: .object(pack), now: now.addingTimeInterval(1))
    #expect(try device.plan(for: .object(pack)).isEmpty)
    #expect(try device.object(pack)?.fields["deadline"] == nil)

    let moved = try device.move(trip, to: shared, now: now.addingTimeInterval(2))
    #expect(try device.movedTo(trip) == moved && device.object(trip) == nil)
    for space in [shared, home] {
        _ = try await device.sync(space, over: net.client(alice), now: now.addingTimeInterval(3))
    }
    #expect(try device.pending() == 0)
    #expect(try device.position(between: "a0", and: "a1") == "a0V")
    #expect(try device.position(between: nil, and: nil) == "a0")
}

@Test func repeatsAfterCompletionInTheUsersTimeZone() throws {
    let device = try joined(alice)
    let east = try #require(TimeZone(secondsFromGMT: 13 * 3600))
    let rule: JSONValue = ["rule": "FREQ=DAILY", "mode": "afterCompletion", "anchor": .string(today)]
    let water = try device.create(.item, in: personal(alice), ["title": "Water", "repeat": rule], now: now)
    let made = try device.materializeRepeats(today: today, now: now, timeZone: east)
    #expect(try titles(device, \.today) == ["Water"])
    // Noon UTC on the day after `today`, which 13 hours east is one later.
    let noon = try #require(ISO8601DateFormatter().date(from: "2026-12-07T12:00:00Z"))
    try device.toggleDone(made[0], now: noon)
    #expect(try device.occurrences(of: water, after: today, limit: 3, timeZone: east) == ["2026-12-09"])
    let next = try device.lists(today: today, timeZone: east).upcoming
    #expect(next == [Listed(object: water, date: "2026-12-09")])
    #expect(try device.rows(next, today: today).first?.repeats == true)
    #expect(throws: AttodoError.self) { try device.toggleDone(water, now: noon) }
}

@Test func joinsLeavesAndRemovesLists() async throws {
    let net = try network()
    let device = try joined(alice)
    func isJoined() throws -> Bool? { try device.spaces().first { $0.space == shared }?.joined }
    #expect(try isJoined() == false)
    try device.joinList(shared, now: now)
    #expect(try isJoined() == true)
    let refused = #expect(throws: AttodoError.self) { try device.removeSpace(shared) }
    #expect(refused?.code == "Unsent")
    _ = try await device.sync(shared, over: net.client(alice), now: now)
    try device.leaveList(shared)
    _ = try await device.sync(shared, over: net.client(alice), now: now)
    #expect(try device.adoptNow(from: bob, in: shared) == 0)
    #expect(try device.rejected(in: shared).isEmpty)
    try device.dismissRejected(in: shared)
    try device.removeSpace(shared)
    #expect(try device.spaces().count == 1)
}

@Test func failsASyncItCantDo() async throws {
    let net = try network()
    let a = try joined(alice)
    do {
        _ = try await a.sync(shared, over: Unreachable())
        Issue.record("synced while offline")
    } catch let e as AttodoError {
        #expect((e.name, e.code) == ("SyncFailure", "Transport:Network"))
    }
    #expect(!a.isSyncing)

    try net.fail(alice, with: .xrpc(status: 400, error: "SpaceDeleted", message: "gone"))
    do {
        _ = try await a.sync(shared, over: net.client(alice))
        Issue.record("synced a deleted space")
    } catch let e as AttodoError {
        #expect(e.name == "SyncFailure")
        #expect(e.code == "AccessLost:SpaceDeleted")
    }
    #expect(try a.spaces().first { $0.space == shared }?.readOnly == true)
}

@Test func cancels() async throws {
    let net = try network()
    let a = try joined(alice)
    try a.addTodo("Kept", in: shared, when: .anytime, today: today)
    let gate = Gate()
    let syncing = Task { try await a.sync(shared, over: Gated(inner: net.client(alice), gate: gate)) }

    await gate.requestIsOut()
    syncing.cancel()
    await gate.release()
    await #expect(throws: CancellationError.self) { try await syncing.value }
    #expect(!a.isSyncing)
    #expect(try a.pending() == 1)

    // The next sync sends what the cancelled one didn't.
    let report = try await a.sync(shared, over: net.client(alice))
    #expect(report.flush.written == 1)
    #expect(try a.pending() == 0)
}

@Test func makesLocalDates() {
    // 23:30 UTC on 5 December is already the 6th in Auckland.
    let instant = Date(timeIntervalSince1970: 1_796_513_400)
    #expect(localDate(instant, in: TimeZone(identifier: "UTC")!) == "2026-12-05")
    #expect(localDate(instant, in: TimeZone(identifier: "Pacific/Auckland")!) == "2026-12-06")
}
