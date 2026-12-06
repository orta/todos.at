import Attodo
import CryptoKit
import Foundation

/// What a session keeps between launches.
struct StoredSession: Codable, Sendable {
    var did: String
    var handle: String?
    var pds: URL
    var clientID: String
    var server: AuthorizationServerMetadata
    var dpopKey: Data
    var accessToken: String
    var refreshToken: String?
    var expiresAt: Date?
    var scope: String
}

/// A signed-in account: its OAuth session at its PDS. Requests made through
/// it carry DPoP-bound tokens, which it refreshes as they expire, keeping
/// the new ones in the app's `SessionStore`.
///
/// `transport` syncs the account's spaces; `personalSpace()` and
/// `joinedSharedSpaces()` find them.
public actor AtprotoSession {
    /// The account's DID.
    public nonisolated let did: String
    /// Its handle when it signed in, if the handle checked out.
    public nonisolated let handle: String?
    /// The scopes the session was granted.
    public nonisolated let scope: String

    /// The account's PDS.
    public private(set) var pds: URL
    /// Whether the session has ended: signed out, or refused by the server.
    public private(set) var hasEnded = false

    private var stored: StoredSession
    private let dpop: DPoPKey
    private let server: OAuthServer
    private let resourceNonces = DPoPNonces()
    private let store: any SessionStore
    let resolver: IdentityResolver
    let network: AtprotoNetwork
    private let ended: @Sendable (String) -> Void
    private var refreshing: (token: String, task: Task<Void, Error>)?
    /// The space credentials the transport has been given, by space.
    nonisolated let credentials = SpaceCredentials()

    init(_ stored: StoredSession, client: OAuthClient, serverNonces: DPoPNonces, store: any SessionStore, resolver: IdentityResolver, network: AtprotoNetwork, ended: @escaping @Sendable (String) -> Void) throws {
        self.stored = stored
        did = stored.did
        handle = stored.handle
        scope = stored.scope
        pds = stored.pds
        dpop = DPoPKey(try P256.Signing.PrivateKey(rawRepresentation: stored.dpopKey))
        server = OAuthServer(metadata: stored.server, client: client, dpop: dpop, nonces: serverNonces, network: network)
        self.store = store
        self.resolver = resolver
        self.network = network
        self.ended = ended
    }

    /// The engine's `Transport` for this account. Space credentials are
    /// kept with the session, so they're reused across syncs.
    public nonisolated var transport: SpaceTransport {
        SpaceTransport(session: self)
    }

    /// Revokes the session at its server and forgets it.
    public func signOut() async {
        guard !hasEnded else { return }
        if let refresh = stored.refreshToken { await server.revoke(refresh) }
        await server.revoke(stored.accessToken)
        end()
    }

    // MARK: - Requests

    /// An XRPC query to the account's PDS, decoded.
    public func query<T: Decodable>(_ nsid: String, _ params: [String: String] = [:], as type: T.Type = T.self) async throws -> T {
        let (data, response) = try await xrpc(nsid, params.sorted { $0.key < $1.key }.map { ($0.key, $0.value) })
        return try XRPC.decode(T.self, data, response)
    }

    /// An XRPC procedure at the account's PDS, decoded.
    public func procedure<T: Decodable>(_ nsid: String, body: some Encodable & Sendable, as type: T.Type = T.self) async throws -> T {
        let (data, response) = try await xrpc(nsid, body: try JSONEncoder().encode(body))
        return try XRPC.decode(T.self, data, response)
    }

    /// A query, answered as it comes.
    func xrpc(_ nsid: String, _ params: [(String, String?)], headers: [String: String] = [:]) async throws -> (Data, HTTPURLResponse) {
        try await send { pds in XRPC.query(XRPC.url(pds, nsid, params), headers: headers) }
    }

    /// A procedure, answered as it comes.
    func xrpc(_ nsid: String, body: Data, headers: [String: String] = [:]) async throws -> (Data, HTTPURLResponse) {
        try await send { pds in XRPC.procedure(XRPC.url(pds, nsid), body: body, headers: headers) }
    }

    /// Sends a request to the PDS with the session's token, refreshing it
    /// first if it has expired, or if the PDS says it has.
    func send(_ make: @Sendable (URL) -> URLRequest) async throws -> (Data, HTTPURLResponse) {
        if hasEnded { throw AtprotoError.sessionEnded(did: did) }
        if let expiry = stored.expiresAt, expiry < Date().addingTimeInterval(10) {
            try await refresh(replacing: stored.accessToken)
        }
        let token = stored.accessToken
        let first = try await network.sendDPoP(make(pds), key: dpop, nonces: resourceNonces, accessToken: token, authServer: false)
        guard Self.isInvalidToken(first.1) else { return first }
        try await refresh(replacing: token)
        let second = try await network.sendDPoP(make(pds), key: dpop, nonces: resourceNonces, accessToken: stored.accessToken, authServer: false)
        if Self.isInvalidToken(second.1) {
            // A fresh token refused too: the PDS no longer takes this server's.
            end()
            throw AtprotoError.sessionEnded(did: did)
        }
        return second
    }

    static func isInvalidToken(_ response: HTTPURLResponse) -> Bool {
        guard response.statusCode == 401, let challenge = response.value(forHTTPHeaderField: "WWW-Authenticate") else { return false }
        return (challenge.hasPrefix("DPoP") || challenge.hasPrefix("Bearer")) && challenge.contains("error=\"invalid_token\"")
    }

    // MARK: - Refreshing

    /// Refreshes the tokens, unless they already have been since `token`
    /// was refused. One refresh at a time: refresh tokens are single use.
    private func refresh(replacing token: String) async throws {
        if let refreshing, refreshing.token == token { return try await refreshing.task.value }
        guard stored.accessToken == token else { return }
        let task = Task { try await performRefresh() }
        refreshing = (token, task)
        defer { if refreshing?.token == token { refreshing = nil } }
        try await task.value
    }

    private func performRefresh() async throws {
        guard let refreshToken = stored.refreshToken else {
            end()
            throw AtprotoError.sessionEnded(did: did)
        }
        let pds: URL
        let answer: TokenResponse
        do {
            // The account must still be the issuer's before its tokens are.
            pds = try await OAuthDiscovery.verifyIssuer(server.metadata.issuer, for: did, resolver: resolver, network: network).pds
            answer = try await server.token([("grant_type", "refresh_token"), ("refresh_token", refreshToken)])
            guard answer.sub == did else { throw AtprotoError.invalid("refreshed tokens are for \(answer.sub ?? "nobody")") }
        } catch AtprotoError.xrpc(let e) where e.status == 400 || e.status == 401 {
            // invalid_grant and the like: the grant is gone.
            end()
            throw AtprotoError.sessionEnded(did: did)
        } catch AtprotoError.invalid(let message) {
            end()
            throw AtprotoError.invalid(message)
        }
        stored.accessToken = answer.access_token
        stored.refreshToken = answer.refresh_token ?? refreshToken
        stored.expiresAt = answer.expires_in.map { Date().addingTimeInterval($0) }
        stored.pds = pds
        self.pds = pds
        try? store.save(JSONEncoder().encode(stored))
    }

    private func end() {
        guard !hasEnded else { return }
        hasEnded = true
        try? store.clear()
        ended(did)
    }
}
