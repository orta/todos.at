// The transport against @atproto/space's own host code: the JS transport
// tests' fake network (js/atproto/test/host.ts), served over HTTP by
// fake-host.mjs. It issues real space credentials and checks their request
// signatures, answers with real MACs and keeps real commits, so a sync here
// is checked as a real host would check it. Runs when ATTODO_FAKE_HOST names
// the server (swift/interop.sh starts one).
import Attodo
import CryptoKit
import Foundation
import Testing

@testable import AttodoAtproto

let fakeHost = ProcessInfo.processInfo.environment["ATTODO_FAKE_HOST"].flatMap(URL.init(string:))

func plc(_ name: String) -> String {
    "did:plc:" + name.padding(toLength: 24, withPad: String(name.last!), startingAt: 0)
}

let alice = plc("alice")
let bob = plc("bob")
let group = plc("group")
let shared = "at:space/\(group)/at.todos.sharedSpace/kitchen"
let today = "2026-12-06"

/// A fresh network on the fake host, with these accounts and spaces.
struct World {
    let id: String
    let base: URL

    struct Entry: Decodable, Equatable {
        var nsid: String
        var oauth: String?
        var audience: String?
    }

    static func make(_ dids: [String], spaces: [(String, [String]?)] = []) async throws -> World {
        let base = try #require(fakeHost)
        struct Space: Encodable {
            var space: String
            var writers: [String]?
        }
        struct Body: Encodable {
            var dids: [String]
            var spaces: [Space]
            /// What the host's sessions were granted: `listSpaces` checks it.
            var scope = Atproto.scope
        }
        var request = URLRequest(url: base.appendingPathComponent("_test/world"))
        request.httpMethod = "POST"
        request.httpBody = try JSONEncoder().encode(Body(dids: dids, spaces: spaces.map { Space(space: $0.0, writers: $0.1) }))
        let (data, _) = try await URLSession.shared.data(for: request)
        struct Answer: Decodable { var world: String }
        return World(id: try JSONDecoder().decode(Answer.self, from: data).world, base: base)
    }

    /// Sends what's meant for `https://pds.test` and `https://plc.directory` to the fake host.
    var network: AtprotoNetwork {
        let (id, base) = (id, base)
        return AtprotoNetwork(fetch: { request in
            var r = request
            var parts = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)!
            r.setValue(request.url!.origin, forHTTPHeaderField: "X-Origin")
            r.setValue(id, forHTTPHeaderField: "X-World")
            (parts.scheme, parts.host, parts.port) = (base.scheme, base.host, base.port)
            r.url = parts.url
            return try await AtprotoNetwork.urlSession(.shared)(r)
        })
    }

    /// A signed-in session for `did`, as if from OAuth: the fake host takes
    /// the access token as the account's DID.
    func session(_ did: String) throws -> AtprotoSession {
        let server = AuthorizationServerMetadata(
            issuer: "https://pds.test", authorization_endpoint: "https://pds.test/oauth/authorize", token_endpoint: "https://pds.test/oauth/token")
        let stored = StoredSession(
            did: did, handle: nil, pds: URL(string: "https://pds.test")!, clientID: "test", server: server,
            dpopKey: P256.Signing.PrivateKey().rawRepresentation, accessToken: did, refreshToken: nil, expiresAt: nil, scope: Atproto.scope)
        let network = network
        return try AtprotoSession(
            stored, client: .loopback(), serverNonces: DPoPNonces(), store: MemorySessionStore(), resolver: IdentityResolver(network: network),
            network: network, ended: { _ in })
    }

    func log() async throws -> [Entry] {
        try await control("log", body: nil, as: [Entry].self)
    }

    func tamperMACs(_ tamper: Bool) async throws {
        _ = try await control("tamper", body: ["tamper": tamper], as: [String: String].self)
    }

    private func control<T: Decodable>(_ path: String, body: [String: Bool]?, as: T.Type) async throws -> T {
        var request = URLRequest(url: base.appendingPathComponent("_test/\(path)"))
        request.setValue(id, forHTTPHeaderField: "X-World")
        if let body {
            request.httpMethod = "POST"
            request.httpBody = try JSONEncoder().encode(body)
        }
        let (data, _) = try await URLSession.shared.data(for: request)
        return try JSONDecoder().decode(T.self, from: data)
    }
}

func titles(_ device: Device, _ list: KeyPath<Lists, [Listed]>) throws -> [String] {
    try device.rows(device.lists(today: today)[keyPath: list], today: today).map(\.title)
}

@Suite(.enabled(if: fakeHost != nil, "set ATTODO_FAKE_HOST: swift/interop.sh runs these"), .serialized)
struct Interop {
    @Test func sharesAList() async throws {
        let world = try await World.make([alice, bob, group], spaces: [(shared, [alice, bob])])
        let (a, b) = (try Device(me: alice), try Device(me: bob))
        for d in [a, b] { try d.addSpace(shared, kind: .shared) }
        let (aliceNet, bobNet) = (try world.session(alice).transport, try world.session(bob).transport)

        let milk = try a.addTodo("Oat milk", in: shared, when: .anytime, today: today)
        let written = try await a.sync(shared, over: aliceNet)
        #expect(written.flush.written == 1)
        #expect(try a.pending() == 0)

        let pulled = try await b.sync(shared, over: bobNet)
        #expect(pulled.pull.failed.isEmpty)
        #expect(try b.rows(b.spaceList(shared), today: today).map(\.title) == ["Oat milk"])

        try b.toggleDone(milk)
        _ = try await b.sync(shared, over: bobNet)
        let back = try await a.sync(shared, over: aliceNet)
        #expect(back.pull.failed.isEmpty)
        #expect(try titles(a, \.logbook) == ["Oat milk"])

        // Bob read Alice's repo with a space credential presented to her,
        // listed the writers with one presented to the group, and wrote to
        // his own repo with his session.
        let log = try await world.log()
        #expect(log.contains { $0.audience == alice && $0.nsid != "com.atproto.space.listWriters" })
        #expect(log.contains { $0.nsid == "com.atproto.space.listWriters" && $0.audience == group })
        #expect(log.contains { $0.nsid == "com.atproto.space.applyWrites" && $0.oauth == bob })
        #expect(log.contains { $0.nsid == "com.atproto.space.getDelegationToken" && $0.oauth == bob })
    }

    @Test func syncsThePersonalSpaceItFindsOrMakes() async throws {
        let world = try await World.make([alice])
        let session = try world.session(alice)
        let space = try await session.personalSpace()
        #expect(space == Atproto.personalSpace(of: alice))
        #expect(try await session.personalSpace() == space)

        let (phone, laptop) = (try Device(me: alice), try Device(me: alice))
        for d in [phone, laptop] { try d.addSpace(space, kind: .personal) }
        try phone.addTodo("Call mum", in: space, when: .today, today: today)
        _ = try await phone.sync(space, over: session.transport)
        let report = try await laptop.sync(space, over: try world.session(alice).transport)
        #expect(report.pull.failed.isEmpty)
        #expect(try titles(laptop, \.today) == ["Call mum"])

        // The personal space is the user's alone, on their PDS: every request
        // went with their session.
        let log = try await world.log()
        #expect(log.filter { $0.nsid == "com.atproto.space.createSpace" }.count == 1)
        #expect(log.allSatisfy { $0.oauth == alice })
    }

    @Test func snapshotsARepoItHasNeverSeen() async throws {
        let world = try await World.make([alice, bob, group], spaces: [(shared, [alice, bob])])
        let a = try Device(me: alice)
        try a.addSpace(shared, kind: .shared)
        for i in 1...3 { try a.addTodo("To-do \(i)", in: shared, when: .anytime, today: today) }
        _ = try await a.sync(shared, over: try world.session(alice).transport)

        // Straight to the transport: a snapshot is records and a commit they add up to.
        let transport = try world.session(bob).transport
        let snapshot = try await transport.getSnapshot(space: shared, repo: alice).get()
        #expect(snapshot.commit.repo == alice)
        #expect(snapshot.records.filter { $0.path.collection == "at.todos.item" }.count == 3)
        let missing = try await transport.getRecord(space: shared, repo: alice, path: RecordPath(collection: "at.todos.item", rkey: "3mwcj3b6uak2f")).get()
        #expect(missing == nil)
        let first = try #require(snapshot.records.first)
        let record = try await transport.getRecord(space: shared, repo: alice, path: first.path).get()
        #expect(record?.cid == first.cid)
        let writers = try await transport.listWriters(space: shared, since: nil, cursor: nil).get()
        #expect(writers.entries.map(\.repo) == [alice])
    }

    @Test func refusesAnswersWhoseMACsDontCheckOut() async throws {
        let world = try await World.make([alice, bob, group], spaces: [(shared, [alice, bob])])
        let a = try Device(me: alice)
        try a.addSpace(shared, kind: .shared)
        try a.addTodo("Oat milk", in: shared, when: .anytime, today: today)
        _ = try await a.sync(shared, over: try world.session(alice).transport)

        try await world.tamperMACs(true)
        let transport = try world.session(bob).transport
        let result = try await transport.getSnapshot(space: shared, repo: alice)
        guard case .failure(.server(let status, _)) = result else {
            Issue.record("a tampered MAC was taken: \(result)")
            return
        }
        #expect(status == 502)

        let b = try Device(me: bob)
        try b.addSpace(shared, kind: .shared)
        let report = try await b.sync(shared, over: transport)
        #expect(report.pull.failed.map(\.repo) == [alice])
        #expect(try b.rows(b.spaceList(shared), today: today).isEmpty)

        try await world.tamperMACs(false)
        let again = try await b.sync(shared, over: transport)
        #expect(again.pull.failed.isEmpty)
        #expect(try b.rows(b.spaceList(shared), today: today).map(\.title) == ["Oat milk"])
    }

    @Test func passesHostErrorsOnByName() async throws {
        let world = try await World.make([alice, bob, group], spaces: [(shared, [alice])])
        let transport = try world.session(bob).transport
        // Bob may read the space (the fake grants credentials to anyone),
        // but may not write to it.
        let refused = try await transport.applyWrites(
            space: shared, writes: [.create(path: RecordPath(collection: "at.todos.item", rkey: "3mwcj3b6uak2f"), value: .object(["$type": .string("at.todos.item")]))])
        #expect(refused == .failure(.xrpc(status: 403, error: "NotAuthorized", message: "not a writer")))
        let nowhere = try await transport.listRepoOps(space: "at:space/\(group)/at.todos.sharedSpace/nowhere", repo: alice, since: "2222222222222", cursor: nil)
        guard case .failure(.xrpc(_, "SpaceNotFound", _)) = nowhere else {
            Issue.record("expected SpaceNotFound, got \(nowhere)")
            return
        }
    }
}
