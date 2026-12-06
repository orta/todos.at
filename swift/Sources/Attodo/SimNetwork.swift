import CAttodo
import Foundation

/// An in-memory atproto network: a PDS per account and a space host,
/// behaving as the reference implementations do. The engine's own tests run
/// on it. For demos and an app's tests: ``client(_:)`` is a ``Transport``
/// that answers through the same JSON a real one does.
public final class SimNetwork: @unchecked Sendable {
    // Sendable: the library locks the network on every call.
    private let handle: OpaquePointer

    public init() {
        handle = attodo_sim_new()
    }

    deinit {
        attodo_sim_free(handle)
    }

    private func call(_ method: String, _ args: Args) throws {
        try nothing(attodo_sim_call(handle, method, try args.text))
    }

    /// A space. `writers` and `readers` are the DIDs allowed; `nil` lets
    /// anyone, as for a personal space, which only its owner writes.
    public func createSpace(_ space: String, writers: [String]? = nil, readers: [String]? = nil) throws {
        var args: [String: any Encodable] = ["space": space]
        if let writers { args["writers"] = writers }
        if let readers { args["readers"] = readers }
        try call("createSpace", Args(args))
    }

    /// Takes `did` out of the space's writers.
    public func removeWriter(_ did: String, from space: String) throws {
        try call("removeWriter", Args(["space": space, "did": did]))
    }

    /// Lets `did` write to the space again.
    public func allowWriter(_ did: String, in space: String) throws {
        try call("allowWriter", Args(["space": space, "did": did]))
    }

    /// Fails a call `did` makes with `error`, unapplied: the next one, or the
    /// one after `skip` more have gone through.
    public func fail(_ did: String, with error: TransportError, skip: Int = 0) throws {
        try call("fail", Args(["did": did, "error": error, "skip": skip]))
    }

    /// Applies the next `applyWrites` by `did`, but loses its response.
    public func loseResponse(_ did: String) throws {
        try call("loseResponse", Args(["did": did]))
    }

    /// A transport for the account `did`.
    public func client(_ did: String) -> SimTransport {
        SimTransport(network: self, did: did)
    }

    func answer(_ did: String, _ request: Args) -> Data {
        guard let text = try? request.text else { return Data() }
        return take(attodo_sim_answer(handle, did, text))
    }
}

/// One account's view of a ``SimNetwork``.
public struct SimTransport: Transport {
    public let network: SimNetwork
    public let did: String

    private func ask<V: Codable>(_ method: String, _ space: String, _ fields: [String: any Encodable], as type: V.Type) -> Result<V?, TransportError> {
        var args = fields
        args["method"] = method
        args["space"] = space
        let data = network.answer(did, Args(args))
        do {
            return try JSON.decode(Answer<V>.self, from: data).optional
        } catch {
            return .failure(.server(status: 502, message: "invalid response: \(error)"))
        }
    }

    private func required<V: Codable>(_ r: Result<V?, TransportError>) -> Result<V, TransportError> {
        r.flatMap { v in v.map { .success($0) } ?? .failure(.server(status: 502, message: "invalid response: value is missing")) }
    }

    public func listWriters(space: String, since: String?, cursor: String?) async throws -> Result<WritersPage, TransportError> {
        var f: [String: any Encodable] = [:]
        if let since { f["since"] = since }
        if let cursor { f["cursor"] = cursor }
        return required(ask("listWriters", space, f, as: WritersPage.self))
    }

    public func listRepoOps(space: String, repo: String, since: String, cursor: String?) async throws -> Result<OpsPage, TransportError> {
        var f: [String: any Encodable] = ["repo": repo, "since": since]
        if let cursor { f["cursor"] = cursor }
        return required(ask("listRepoOps", space, f, as: OpsPage.self))
    }

    public func getRecord(space: String, repo: String, path: RecordPath) async throws -> Result<RepoRecord?, TransportError> {
        ask("getRecord", space, ["repo": repo, "path": path], as: RepoRecord.self)
    }

    public func getSnapshot(space: String, repo: String) async throws -> Result<Snapshot, TransportError> {
        required(ask("getSnapshot", space, ["repo": repo], as: Snapshot.self))
    }

    public func applyWrites(space: String, writes: [Write]) async throws -> Result<WriteOk, TransportError> {
        required(ask("applyWrites", space, ["writes": writes], as: WriteOk.self))
    }
}
