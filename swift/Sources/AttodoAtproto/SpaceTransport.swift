import Attodo
import CryptoKit
import Foundation

/// The engine's `Transport` over atproto spaces, for a signed-in account.
///
/// Requests are routed as `@atproto/lex-space` routes them: the account's
/// own repo is read and written at its PDS with its OAuth session; another
/// account's repo is read at that account's PDS with a space credential;
/// and `listWriters` goes to the space host with the credential. Commits
/// and records read come back with MACs, which are checked here; the engine
/// checks the rest (docs/transport.md).
public struct SpaceTransport: Transport {
    public let session: AtprotoSession

    static let writersPage = 100
    static let opsPage = 100
    static let recordsPage = 1000

    public init(session: AtprotoSession) {
        self.session = session
    }

    private var me: String { session.did }

    // MARK: - The five calls

    public func listWriters(space: String, since: String?, cursor: String?) async throws -> Result<WritersPage, TransportError> {
        await call {
            // The cursor is a space revision: resume after the later of the two.
            let c = cursor.flatMap { Self.isTID($0) ? $0 : nil }
            let after = [since, c].compactMap { $0 }.max()
            let authority = try Atproto.authority(of: space)
            let (data, response) = try await withCredential(space: space, audience: authority) { host, headers in
                XRPC.query(
                    XRPC.url(host, "com.atproto.space.listWriters", [("space", space), ("limit", String(Self.writersPage)), ("cursor", after)]),
                    headers: headers)
            }
            struct Page: Decodable {
                struct Entry: Decodable {
                    var type: String?
                    var repo: String
                    var spaceRev: String
                    var repoRev: String?
                    enum CodingKeys: String, CodingKey {
                        case type = "$type"
                        case repo, spaceRev, repoRev
                    }
                }
                var repos: [Entry]
                var cursor: String?
            }
            let page = try XRPC.decode(Page.self, data, response)
            let entries = page.repos.compactMap { r -> WriterEntry? in
                switch r.type {
                case "com.atproto.space.defs#repoWrite": WriterEntry(repo: r.repo, spaceRev: r.spaceRev, repoRev: r.repoRev ?? "")
                case "com.atproto.space.defs#repoRemoved": WriterEntry(repo: r.repo, spaceRev: r.spaceRev, repoRev: nil)
                default: nil  // a kind this version doesn't know
                }
            }
            return WritersPage(entries: entries, cursor: page.cursor)
        }
    }

    public func listRepoOps(space: String, repo: String, since: String, cursor: String?) async throws -> Result<OpsPage, TransportError> {
        await call {
            struct Page: Decodable {
                struct Op: Decodable {
                    var rev: String
                    var collection: String
                    var rkey: String
                    var cid: String?
                    var prev: String?
                    var value: JSONValue?
                }
                var ops: [Op]
                var commit: Commit
                var cursor: String?
            }
            let params = [("space", space), ("repo", repo), ("since", since), ("limit", String(Self.opsPage)), ("cursor", cursor)]
            let page = try await withMAC(.commit, space: space, repo: repo, nsid: "com.atproto.space.listRepoOps", params) { data, response, key in
                let page = try XRPC.decode(Page.self, data, response)
                try Self.verify(page.commit, space: space, repo: repo, key: key, response: response)
                return page
            }
            let ops = page.ops.map { o in
                OpEntry(rev: o.rev, path: RecordPath(collection: o.collection, rkey: o.rkey), cid: o.cid, prev: o.prev, value: o.value)
            }
            return OpsPage(ops: ops, commit: page.commit, cursor: page.cursor)
        }
    }

    public func getRecord(space: String, repo: String, path: RecordPath) async throws -> Result<RepoRecord?, TransportError> {
        await call {
            struct Answer: Decodable {
                var uri: String
                var cid: String
                var value: JSONValue
            }
            let params = [("space", space), ("repo", repo), ("collection", path.collection), ("rkey", path.rkey)]
            do {
                let answer: Answer
                if repo == me {
                    // The account's own PDS, through its session: nothing to vouch for.
                    let (data, response) = try await session.xrpc("com.atproto.space.getRecord", params)
                    answer = try XRPC.decode(Answer.self, data, response)
                } else {
                    let uri = "\(space)/\(repo)/\(path.collection)/\(path.rkey)"
                    answer = try await withMAC(.record, space: space, repo: repo, nsid: "com.atproto.space.getRecord", params) { data, response, key in
                        let answer = try XRPC.decode(Answer.self, data, response)
                        guard answer.uri == uri else { throw MACFailure("record is not the one requested: \(answer.uri)") }
                        try SpaceMAC.verifyRecord(uri: uri, cid: answer.cid, key: key) { response.value(forHTTPHeaderField: $0) }
                        return answer
                    }
                }
                return RepoRecord(cid: answer.cid, value: answer.value)
            } catch AtprotoError.xrpc(let e) where e.error == "RecordNotFound" {
                return nil
            }
        }
    }

    public func getSnapshot(space: String, repo: String) async throws -> Result<Snapshot, TransportError> {
        await call {
            struct Page: Decodable {
                struct Record: Decodable {
                    var collection: String
                    var rkey: String
                    var cid: String
                    var value: JSONValue?
                }
                var records: [Record]
                var cursor: String?
            }
            // Every record, then the commit they should add up to. The engine
            // checks them against it, and tries again later if the repo
            // changed in between.
            var records: [Snapshot.Record] = []
            var cursor: String? = nil
            repeat {
                let params = [("space", space), ("repo", repo), ("limit", String(Self.recordsPage)), ("cursor", cursor)]
                let (data, response) = try await send(space: space, repo: repo) { host, headers in
                    XRPC.query(XRPC.url(host, "com.atproto.space.listRecords", params), headers: headers)
                }
                let page = try XRPC.decode(Page.self, data, response)
                for r in page.records {
                    guard let value = r.value else { throw AtprotoError.invalid("\(r.collection)/\(r.rkey) was listed without its value") }
                    records.append(Snapshot.Record(path: RecordPath(collection: r.collection, rkey: r.rkey), cid: r.cid, value: value))
                }
                if page.records.isEmpty || page.cursor == cursor { break }
                cursor = page.cursor
            } while cursor != nil

            struct Latest: Decodable { var commit: Commit }
            let latest = try await withMAC(.commit, space: space, repo: repo, nsid: "com.atproto.space.getLatestCommit", [("space", space), ("repo", repo)]) {
                data, response, key in
                let latest = try XRPC.decode(Latest.self, data, response)
                try Self.verify(latest.commit, space: space, repo: repo, key: key, response: response)
                return latest
            }
            return Snapshot(commit: latest.commit, records: records)
        }
    }

    public func applyWrites(space: String, writes: [Write]) async throws -> Result<WriteOk, TransportError> {
        await call {
            // Written as they come: the values hold other apps' fields too.
            struct Op: Encodable {
                var type: String
                var collection: String
                var rkey: String
                var value: JSONValue?
                enum CodingKeys: String, CodingKey {
                    case type = "$type"
                    case collection, rkey, value
                }
            }
            struct Body: Encodable {
                var space: String
                var repo: String
                var writes: [Op]
            }
            let ops = writes.map { w -> Op in
                switch w {
                case .create(let path, let value): Op(type: "com.atproto.space.applyWrites#create", collection: path.collection, rkey: path.rkey, value: value)
                case .update(let path, let value): Op(type: "com.atproto.space.applyWrites#update", collection: path.collection, rkey: path.rkey, value: value)
                case .delete(let path): Op(type: "com.atproto.space.applyWrites#delete", collection: path.collection, rkey: path.rkey)
                }
            }
            let body = try JSONEncoder().encode(Body(space: space, repo: me, writes: ops))
            let (data, response) = try await session.xrpc("com.atproto.space.applyWrites", body: body)
            guard (200..<300).contains(response.statusCode) else { throw AtprotoError.xrpc(XRPCError.from(response, data)) }
            return WriteOk(rateLimit: Self.rateLimit(response))
        }
    }

    // MARK: - Routing

    /// Sends a request about `repo`: to the account's own PDS with its
    /// session, or to the repo's PDS with the space credential.
    func send(space: String, repo: String, _ make: @escaping @Sendable (URL, [String: String]) -> URLRequest) async throws -> (Data, HTTPURLResponse) {
        if repo == me { return try await session.send { make($0, [:]) } }
        return try await withCredential(space: space, audience: repo, make)
    }

    /// Sends a request with the space credential to `audience`'s PDS, and once
    /// more with a new credential if it's refused.
    func withCredential(space: String, audience: String, _ make: @Sendable (URL, [String: String]) -> URLRequest) async throws -> (Data, HTTPURLResponse) {
        for renew in [false, true] {
            // The host first, so no credential is asked for if it can't be found.
            guard let host = try await session.resolver.document(audience, fresh: renew).pds else { throw AtprotoError.invalid("\(audience) has no PDS") }
            let credential = try await credential(space, renew: renew)
            let headers = try CredentialSignature.headers(credential: credential.token, audience: audience, key: credential.key)
            let (data, response) = try await session.network.send(make(host, headers))
            if response.statusCode == 401 && !renew { continue }
            return (data, response)
        }
        fatalError("unreachable")
    }

    func credential(_ space: String, renew: Bool) async throws -> SpaceCredentials.Credential {
        let session = session
        return try await session.credentials.get(space, renew: renew) {
            let authority = try Atproto.authority(of: space)
            guard let spaceHost = try await session.resolver.document(authority, fresh: renew).pds else { throw AtprotoError.invalid("\(authority) has no PDS") }
            struct Token: Decodable { var token: String }
            let (tokenData, tokenResponse) = try await session.xrpc("com.atproto.space.getDelegationToken", [("space", space)])
            let delegation = try XRPC.decode(Token.self, tokenData, tokenResponse).token

            let key = P256.Signing.PrivateKey()
            let keyID = DidKey.format(key.publicKey)
            struct Ask: Encodable {
                var space: String
                var credentialKey: String
                var delegationToken: String
            }
            struct Answer: Decodable {
                var credential: String
                var spaceRev: String?
            }
            let body = try JSONEncoder().encode(Ask(space: space, credentialKey: keyID, delegationToken: delegation))
            let (data, response) = try await session.network.send(XRPC.procedure(XRPC.url(spaceHost, "com.atproto.space.authorizeSpaceSync"), body: body))
            let answer = try XRPC.decode(Answer.self, data, response)
            return try SpaceCredentials.Credential(token: answer.credential, key: key, keyID: keyID)
        }
    }

    /// Asks for a MAC with a fresh key share each time the request is sent,
    /// and checks the answer with the last one sent. A failed check is tried
    /// once more with the repo's DID document fetched again, in case its key
    /// changed.
    func withMAC<T>(
        _ profile: SpaceMAC.Profile, space: String, repo: String, nsid: String, _ params: [(String, String?)],
        verify: (Data, HTTPURLResponse, MACKey) throws -> T
    ) async throws -> T {
        var failure: Error? = nil
        for fresh in [false, true] {
            let document = try await session.resolver.document(repo, fresh: fresh)
            guard let kem = document.kemKey.flatMap({ try? DidKey.p256($0) }) else {
                if fresh { throw AtprotoError.invalid("\(repo) has no #atproto_kem key to check its host's answers with") }
                continue
            }
            let used = Locked<MACKey?>(nil)
            let (data, response) = try await send(space: space, repo: repo) { host, headers in
                var request = XRPC.query(XRPC.url(host, nsid, params), headers: headers)
                if let key = try? SpaceMAC.encapsulate(to: kem) {
                    used.withLock { $0 = key }
                    request.setValue(SpaceMAC.request(profile, keyShare: key.keyShare), forHTTPHeaderField: "Accept-Signature")
                }
                return request
            }
            guard (200..<300).contains(response.statusCode) else { throw AtprotoError.xrpc(XRPCError.from(response, data)) }
            guard let key = used.withLock({ $0 }) else { throw AtprotoError.invalid("couldn't make a key share for \(repo)") }
            do {
                return try verify(data, response, key)
            } catch let e as MACFailure {
                failure = e
            }
        }
        throw AtprotoError.invalid("\(repo)'s answer failed verification: \(failure.map { String(describing: $0) } ?? "no MAC key")")
    }

    static func verify(_ commit: Commit, space: String, repo: String, key: MACKey, response: HTTPURLResponse) throws {
        guard commit.ver == 1 else { throw MACFailure("unsupported commit version: \(commit.ver)") }
        guard commit.repo == repo else { throw MACFailure("commit is for another repo: \(commit.repo)") }
        guard commit.space == space else { throw MACFailure("commit is for another space: \(commit.space)") }
        try SpaceMAC.verify(commit, key: key) { response.value(forHTTPHeaderField: $0) }
    }

    // MARK: - Answers

    /// Runs a call, classifying what it throws as the engine wants it.
    func call<T>(_ body: () async throws -> T) async -> Result<T, TransportError> {
        do {
            if await session.hasEnded { throw AtprotoError.sessionEnded(did: me) }
            return .success(try await body())
        } catch {
            return .failure(Self.transportError(error))
        }
    }

    static func transportError(_ error: Error) -> TransportError {
        switch error {
        case AtprotoError.xrpc(let e) where e.status == 429: .rateLimited(retryAfterMs: e.retryAfterMs ?? 60_000)
        case AtprotoError.xrpc(let e) where e.status >= 500: .server(status: e.status, message: e.description)
        case AtprotoError.xrpc(let e): .xrpc(status: e.status, error: e.error, message: e.message)
        case AtprotoError.network(let m): .network(message: m)
        // A response that doesn't parse or verify: try again later.
        case AtprotoError.invalid(let m): .server(status: 502, message: m)
        case is MACFailure: .server(status: 502, message: String(describing: error))
        case AtprotoError.sessionEnded(let did): .xrpc(status: 401, error: "SessionEnded", message: "the session for \(did) has ended")
        default: .network(message: String(describing: error))
        }
    }

    static func rateLimit(_ response: HTTPURLResponse, now: Date = Date()) -> RateLimit? {
        guard let limit = response.value(forHTTPHeaderField: "RateLimit-Limit").flatMap({ Int($0) }),
            let remaining = response.value(forHTTPHeaderField: "RateLimit-Remaining").flatMap({ Int($0) })
        else { return nil }
        // Epoch seconds, on the reference PDS.
        let reset = response.value(forHTTPHeaderField: "RateLimit-Reset").flatMap { Double($0) } ?? 0
        return RateLimit(limit: limit, remaining: remaining, resetMs: Int64((reset > 0 ? reset : now.timeIntervalSince1970) * 1000))
    }

    static func isTID(_ s: String) -> Bool {
        let chars = Array(s.utf8)
        guard chars.count == 13, "234567abcdefghij".utf8.contains(chars[0]) else { return false }
        return chars.allSatisfy { "234567abcdefghijklmnopqrstuvwxyz".utf8.contains($0) }
    }
}

/// Space credentials, by space: obtained on first use, kept in memory only
/// (they hold a private key), and renewed a minute before they expire.
/// Concurrent requests for one share a single request.
actor SpaceCredentials {
    struct Credential: Sendable {
        let token: String
        let key: P256.Signing.PrivateKey
        let renewAt: Date

        init(token: String, key: P256.Signing.PrivateKey, keyID: String) throws {
            guard let payload = JWT.payload(token) else { throw AtprotoError.invalid("a space credential that isn't a JWT") }
            guard (payload["cnf"] as? [String: Any])?["kid"] as? String == keyID else {
                throw AtprotoError.invalid("a space credential bound to another key")
            }
            guard let exp = (payload["exp"] as? NSNumber)?.doubleValue else { throw AtprotoError.invalid("a space credential with no expiry") }
            let iat = (payload["iat"] as? NSNumber)?.doubleValue ?? exp - 600
            self.token = token
            self.key = key
            renewAt = Date(timeIntervalSince1970: exp - min(60, (exp - iat) / 2))
        }
    }

    private var cache: [String: Credential] = [:]
    private var minting: [String: Task<Credential, Error>] = [:]

    func get(_ space: String, renew: Bool, mint: @escaping @Sendable () async throws -> Credential) async throws -> Credential {
        if !renew, let c = cache[space], c.renewAt > Date() { return c }
        if let task = minting[space] { return try await task.value }
        let task = Task { try await mint() }
        minting[space] = task
        defer { minting[space] = nil }
        do {
            let c = try await task.value
            cache[space] = c
            return c
        } catch {
            cache[space] = nil
            throw error
        }
    }
}
