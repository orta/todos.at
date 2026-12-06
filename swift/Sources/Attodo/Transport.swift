import Foundation

/// The hosts, as the engine calls them (SPEC §8.2). An app implements this
/// over its atproto client: it routes each call to the right host (the
/// user's PDS, the space host, each writer's PDS) and handles OAuth, space
/// credentials, request signatures and response MACs (SPEC §8.7). The
/// engine verifies the rest itself: op logs and snapshots against each
/// repo's commit, and CIDs against values.
///
/// Return `.failure` for an error a host answered with. Anything thrown
/// counts as a network error: the request may or may not have been applied,
/// which is what the engine assumes of a lost response anyway.
///
/// The engine sends one request at a time, and a sync waits for each answer;
/// the device can be read and edited meanwhile.
public protocol Transport: Sendable {
    /// `com.atproto.space.listWriters` at the space host. `since` is a space
    /// revision.
    func listWriters(space: String, since: String?, cursor: String?) async throws -> Result<WritersPage, TransportError>

    /// `com.atproto.space.listRepoOps` at the writer's PDS, its commit's MAC
    /// already checked.
    func listRepoOps(space: String, repo: String, since: String, cursor: String?) async throws -> Result<OpsPage, TransportError>

    /// `getRecord`: `nil` for `RecordNotFound`.
    func getRecord(space: String, repo: String, path: RecordPath) async throws -> Result<RepoRecord?, TransportError>

    /// A full copy of a repo (`getRepo`, or `listRecords` with
    /// `getLatestCommit`) and the commit its records should match.
    func getSnapshot(space: String, repo: String) async throws -> Result<Snapshot, TransportError>

    /// `com.atproto.space.applyWrites` to the user's own repo, as one atomic
    /// batch, with the `RateLimit-*` headers of the answer.
    func applyWrites(space: String, writes: [Write]) async throws -> Result<WriteOk, TransportError>
}

/// How a host failed a request.
public enum TransportError: Error, Hashable, Sendable {
    /// No response: offline, timed out, connection reset. The request may
    /// or may not have been applied.
    case network(message: String)
    /// A 5xx response, or one that doesn't parse or verify.
    case server(status: Int, message: String)
    /// A 429: wait at least this long (`Retry-After`) before trying again.
    case rateLimited(retryAfterMs: Int64)
    /// Any other XRPC error, by name (`RecordNotFound`, `InvalidRecord`,
    /// `SpaceDeleted`…).
    case xrpc(status: Int, error: String, message: String)
}

extension TransportError: Codable {
    private enum Keys: String, CodingKey {
        case kind, message, status, retryAfterMs, error
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let message = try c.decodeIfPresent(String.self, forKey: .message) ?? ""
        switch try c.decode(String.self, forKey: .kind) {
        case "network": self = .network(message: message)
        case "server": self = .server(status: try c.decode(Int.self, forKey: .status), message: message)
        case "rateLimited": self = .rateLimited(retryAfterMs: try c.decode(Int64.self, forKey: .retryAfterMs))
        case "xrpc":
            self = .xrpc(status: try c.decode(Int.self, forKey: .status), error: try c.decode(String.self, forKey: .error), message: message)
        case let kind:
            throw DecodingError.dataCorruptedError(forKey: .kind, in: c, debugDescription: "unknown error kind \(kind)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .network(let message):
            try c.encode("network", forKey: .kind)
            try c.encode(message, forKey: .message)
        case .server(let status, let message):
            try c.encode("server", forKey: .kind)
            try c.encode(status, forKey: .status)
            try c.encode(message, forKey: .message)
        case .rateLimited(let retryAfterMs):
            try c.encode("rateLimited", forKey: .kind)
            try c.encode(retryAfterMs, forKey: .retryAfterMs)
        case .xrpc(let status, let error, let message):
            try c.encode("xrpc", forKey: .kind)
            try c.encode(status, forKey: .status)
            try c.encode(error, forKey: .error)
            try c.encode(message, forKey: .message)
        }
    }
}

/// A record's place in a repo.
public struct RecordPath: Codable, Hashable, Sendable {
    public var collection: String
    public var rkey: String

    public init(collection: String, rkey: String) {
        self.collection = collection
        self.rkey = rkey
    }
}

/// An entry of `listWriters`. `repoRev` is absent for `repoRemoved`. TIDs
/// are strings.
public struct WriterEntry: Codable, Hashable, Sendable {
    public var repo: String
    public var spaceRev: String
    public var repoRev: String?

    public init(repo: String, spaceRev: String, repoRev: String?) {
        self.repo = repo
        self.spaceRev = spaceRev
        self.repoRev = repoRev
    }
}

public struct WritersPage: Codable, Hashable, Sendable {
    public var entries: [WriterEntry]
    public var cursor: String?

    public init(entries: [WriterEntry], cursor: String? = nil) {
        self.entries = entries
        self.cursor = cursor
    }
}

/// Bytes in the data model's JSON form, `{"$bytes": base64}`.
public struct Bytes: Codable, Hashable, Sendable {
    /// Base64, as atproto writes it (no padding is needed).
    public var base64: String

    private enum CodingKeys: String, CodingKey {
        case base64 = "$bytes"
    }

    public init(base64: String) {
        self.base64 = base64
    }

    public init(_ data: Data) {
        base64 = data.base64EncodedString()
    }
}

/// `com.atproto.space.defs#commit`.
public struct Commit: Codable, Hashable, Sendable {
    public var ver: Int
    public var repo: String
    public var space: String
    public var rev: String
    /// The 32-byte LtHash of the repo's records.
    public var data: Bytes

    public init(ver: Int, repo: String, space: String, rev: String, data: Bytes) {
        self.ver = ver
        self.repo = repo
        self.space = space
        self.rev = rev
        self.data = data
    }
}

/// `com.atproto.space.listRepoOps#opEntry`. CIDs are strings; `cid` is
/// absent for a deletion, and `value` when the record changed again later.
public struct OpEntry: Codable, Hashable, Sendable {
    public var rev: String
    public var path: RecordPath
    public var cid: String?
    public var prev: String?
    public var value: JSONValue?

    public init(rev: String, path: RecordPath, cid: String?, prev: String?, value: JSONValue?) {
        self.rev = rev
        self.path = path
        self.cid = cid
        self.prev = prev
        self.value = value
    }
}

public struct OpsPage: Codable, Hashable, Sendable {
    public var ops: [OpEntry]
    public var commit: Commit
    public var cursor: String?

    public init(ops: [OpEntry], commit: Commit, cursor: String? = nil) {
        self.ops = ops
        self.commit = commit
        self.cursor = cursor
    }
}

/// A record and its CID, as `getRecord` returns it.
public struct RepoRecord: Codable, Hashable, Sendable {
    public var cid: String
    public var value: JSONValue

    public init(cid: String, value: JSONValue) {
        self.cid = cid
        self.value = value
    }
}

/// Every record of a repo, and the commit they should match.
public struct Snapshot: Codable, Hashable, Sendable {
    public var commit: Commit
    public var records: [Record]

    public struct Record: Codable, Hashable, Sendable {
        public var path: RecordPath
        public var cid: String
        public var value: JSONValue

        public init(path: RecordPath, cid: String, value: JSONValue) {
            self.path = path
            self.cid = cid
            self.value = value
        }
    }

    public init(commit: Commit, records: [Record]) {
        self.commit = commit
        self.records = records
    }
}

/// One write of an `applyWrites` batch.
public enum Write: Hashable, Sendable {
    case create(path: RecordPath, value: JSONValue)
    case update(path: RecordPath, value: JSONValue)
    case delete(path: RecordPath)

    public var path: RecordPath {
        switch self {
        case .create(let path, _), .update(let path, _), .delete(let path): path
        }
    }
}

extension Write: Codable {
    private enum Keys: String, CodingKey {
        case action, path, value
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let path = try c.decode(RecordPath.self, forKey: .path)
        switch try c.decode(String.self, forKey: .action) {
        case "create": self = .create(path: path, value: try c.decode(JSONValue.self, forKey: .value))
        case "update": self = .update(path: path, value: try c.decode(JSONValue.self, forKey: .value))
        case "delete": self = .delete(path: path)
        case let action:
            throw DecodingError.dataCorruptedError(forKey: .action, in: c, debugDescription: "unknown write action \(action)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        switch self {
        case .create(let path, let value):
            try c.encode("create", forKey: .action)
            try c.encode(path, forKey: .path)
            try c.encode(value, forKey: .value)
        case .update(let path, let value):
            try c.encode("update", forKey: .action)
            try c.encode(path, forKey: .path)
            try c.encode(value, forKey: .value)
        case .delete(let path):
            try c.encode("delete", forKey: .action)
            try c.encode(path, forKey: .path)
        }
    }
}

/// The `RateLimit-*` headers of an answer. `resetMs` is epoch milliseconds.
public struct RateLimit: Codable, Hashable, Sendable {
    public var limit: Int
    public var remaining: Int
    public var resetMs: Int64

    public init(limit: Int, remaining: Int, resetMs: Int64) {
        self.limit = limit
        self.remaining = remaining
        self.resetMs = resetMs
    }
}

/// What `applyWrites` tells the engine: the write budget left, when the
/// host said.
public struct WriteOk: Codable, Hashable, Sendable {
    public var rateLimit: RateLimit?

    public init(rateLimit: RateLimit? = nil) {
        self.rateLimit = rateLimit
    }
}

// MARK: - Answers, as they cross

/// A transport's answer as JSON: `{"ok":true,"value":…}` or
/// `{"ok":false,"error":…}`. `value` is absent for a `getRecord` that found
/// nothing.
struct Answer<Value: Codable>: Codable {
    var ok: Bool
    var value: Value?
    var error: TransportError?

    init(_ result: Result<Value?, TransportError>) {
        switch result {
        case .success(let v): (ok, value, error) = (true, v, nil)
        case .failure(let e): (ok, value, error) = (false, nil, e)
        }
    }

    /// The answer to a call that may find nothing.
    var optional: Result<Value?, TransportError> {
        if ok { return .success(value) }
        return .failure(error ?? .server(status: 502, message: "invalid response: an error without a description"))
    }

    /// The answer to a call that always returns something.
    var required: Result<Value, TransportError> {
        optional.flatMap { v in
            v.map { .success($0) } ?? .failure(.server(status: 502, message: "invalid response: value is missing"))
        }
    }
}

/// A request a sync makes, as the library hands it over.
enum Request: Decodable {
    case listWriters(space: String, since: String?, cursor: String?)
    case listRepoOps(space: String, repo: String, since: String, cursor: String?)
    case getRecord(space: String, repo: String, path: RecordPath)
    case getSnapshot(space: String, repo: String)
    case applyWrites(space: String, writes: [Write])

    private enum Keys: String, CodingKey {
        case method, space, since, cursor, repo, path, writes
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let space = try c.decode(String.self, forKey: .space)
        switch try c.decode(String.self, forKey: .method) {
        case "listWriters":
            self = .listWriters(space: space, since: try c.decodeIfPresent(String.self, forKey: .since), cursor: try c.decodeIfPresent(String.self, forKey: .cursor))
        case "listRepoOps":
            self = .listRepoOps(
                space: space, repo: try c.decode(String.self, forKey: .repo), since: try c.decode(String.self, forKey: .since),
                cursor: try c.decodeIfPresent(String.self, forKey: .cursor))
        case "getRecord":
            self = .getRecord(space: space, repo: try c.decode(String.self, forKey: .repo), path: try c.decode(RecordPath.self, forKey: .path))
        case "getSnapshot":
            self = .getSnapshot(space: space, repo: try c.decode(String.self, forKey: .repo))
        case "applyWrites":
            self = .applyWrites(space: space, writes: try c.decode([Write].self, forKey: .writes))
        case let method:
            throw DecodingError.dataCorruptedError(forKey: .method, in: c, debugDescription: "unknown request \(method)")
        }
    }

    /// Asks `transport`, and returns its answer as JSON text for the library.
    func answer(from transport: any Transport) async -> String {
        switch self {
        case .listWriters(let space, let since, let cursor):
            await ask { try await transport.listWriters(space: space, since: since, cursor: cursor).map(Optional.some) }
        case .listRepoOps(let space, let repo, let since, let cursor):
            await ask { try await transport.listRepoOps(space: space, repo: repo, since: since, cursor: cursor).map(Optional.some) }
        case .getRecord(let space, let repo, let path):
            await ask { try await transport.getRecord(space: space, repo: repo, path: path) }
        case .getSnapshot(let space, let repo):
            await ask { try await transport.getSnapshot(space: space, repo: repo).map(Optional.some) }
        case .applyWrites(let space, let writes):
            await ask { try await transport.applyWrites(space: space, writes: writes).map(Optional.some) }
        }
    }
}

/// Runs one transport call; what it throws is a network error.
private func ask<T: Codable>(_ call: () async throws -> Result<T?, TransportError>) async -> String {
    let result: Result<T?, TransportError>
    do {
        result = try await call()
    } catch {
        result = .failure(.network(message: String(describing: error)))
    }
    return (try? JSON.text(Answer(result))) ?? #"{"ok":false,"error":{"kind":"network","message":"the answer couldn't be encoded"}}"#
}
