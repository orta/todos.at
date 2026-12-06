import Foundation

/// Signs people in to their atproto accounts, and keeps them signed in.
///
/// Make one when the app starts, `restore()` the saved session, and offer
/// sign-in when there's none: `signIn(_:)` shows the server's page in a
/// sheet, and `signInWithBrowser(_:)` opens it in the person's own browser,
/// which comes back to the app through its URL scheme (pass those URLs to
/// `handleRedirect(_:)`). For other ways to show the page, `authorize(_:)`
/// gives its URL and `complete(_:)` takes the URL the browser came back to.
public final class AtprotoAuth: Sendable {
    public let client: OAuthClient
    let store: any SessionStore
    let network: AtprotoNetwork
    let resolver: IdentityResolver

    /// The DIDs of sessions as they end: signed out, or refused by the
    /// server so that the person has to sign in again.
    public let sessionEnded: AsyncStream<String>
    private let endedContinuation: AsyncStream<String>.Continuation

    private struct Pending {
        let server: AuthorizationServerMetadata
        let dpop: DPoPKey
        let nonces: DPoPNonces
        let verifier: String
        let redirectURI: String
        let created: Date
        var waiter: CheckedContinuation<URL, Error>?
        /// The browser came back before anyone waited.
        var arrived: URL?
    }

    private let pending = Locked<[String: Pending]>([:])

    public init(client: OAuthClient, store: any SessionStore, network: AtprotoNetwork = .default) {
        self.client = client
        self.store = store
        self.network = network
        resolver = IdentityResolver(network: network)
        (sessionEnded, endedContinuation) = AsyncStream.makeStream()
    }

    /// The session saved by an earlier sign-in, if there is one. Its tokens
    /// are refreshed when it's first used.
    public func restore() -> AtprotoSession? {
        guard let data = try? store.load(), let stored = try? JSONDecoder().decode(StoredSession.self, from: data) else { return nil }
        // A session from another client can't be refreshed by this one.
        guard stored.clientID == client.clientID else { return nil }
        return try? session(stored, nonces: DPoPNonces())
    }

    private func session(_ stored: StoredSession, nonces: DPoPNonces) throws -> AtprotoSession {
        let continuation = endedContinuation
        return try AtprotoSession(stored, client: client, serverNonces: nonces, store: store, resolver: resolver, network: network) { did in
            continuation.yield(did)
        }
    }

    // MARK: - Signing in, step by step

    /// Where to send someone to sign in, as `handle`, a DID, or the URL of
    /// their PDS or its entryway (`https://bsky.social`).
    public struct SignInRequest: Sendable {
        /// The authorization server's page.
        public let url: URL
        /// The scheme the browser comes back with, for `ASWebAuthenticationSession`.
        public let callbackScheme: String
        let state: String
    }

    /// Asks the account's authorization server to expect a sign-in, and
    /// returns the page to show.
    public func authorize(_ identifier: String) async throws -> SignInRequest {
        try await authorize(identifier, redirectURI: client.redirectURI)
    }

    func authorize(_ identifier: String, redirectURI: String) async throws -> SignInRequest {
        let input = identifier.trimmingCharacters(in: .whitespacesAndNewlines)
        let metadata: AuthorizationServerMetadata
        var loginHint: String? = nil
        if input.hasPrefix("https://") || input.hasPrefix("http://") {
            guard let url = URL(string: input) else { throw AtprotoError.invalid("\(input) isn't a URL") }
            metadata = try await OAuthDiscovery.authorizationServer(forService: url, network: network)
        } else {
            let account = try await resolver.resolve(input)
            guard let pds = account.document.pds else { throw AtprotoError.invalid("\(input) has no PDS") }
            metadata = try await OAuthDiscovery.authorizationServer(forPDS: pds, network: network)
            loginHint = account.handle ?? account.did
        }
        guard client.isLoopback || metadata.client_id_metadata_document_supported == true else {
            throw AtprotoError.invalid("\(metadata.issuer) can't read the app's client metadata")
        }
        if let algs = metadata.dpop_signing_alg_values_supported, !algs.contains("ES256") {
            throw AtprotoError.invalid("\(metadata.issuer) doesn't take ES256 DPoP proofs")
        }

        let dpop = DPoPKey()
        let nonces = DPoPNonces()
        let pkce = PKCE.make()
        let state = Data.random(16).base64URL
        let server = OAuthServer(metadata: metadata, client: client, dpop: dpop, nonces: nonces, network: network)
        var params = [
            ("response_type", "code"),
            ("code_challenge", pkce.challenge),
            ("code_challenge_method", "S256"),
            ("state", state),
            ("redirect_uri", redirectURI),
            ("scope", client.scope),
        ]
        if let loginHint { params.append(("login_hint", loginHint)) }
        let url = try await server.pushAuthorizationRequest(params)

        pending.withLock { pending in
            // Sign-ins nobody finished in an hour won't be.
            pending = pending.filter { $0.value.waiter != nil || $0.value.created.timeIntervalSinceNow > -3600 }
            pending[state] = Pending(server: metadata, dpop: dpop, nonces: nonces, verifier: pkce.verifier, redirectURI: redirectURI, created: Date())
        }
        return SignInRequest(url: url, callbackScheme: URL(string: redirectURI)?.scheme ?? "", state: state)
    }

    /// Finishes a sign-in with the URL the browser came back to: exchanges
    /// its code for tokens, checks them, and saves the session.
    public func complete(_ callback: URL) async throws -> AtprotoSession {
        let params = callback.redirectParameters
        guard let state = params["state"], let p = pending.withLock({ $0.removeValue(forKey: state) }) else {
            throw AtprotoError.invalid("that sign-in isn't one this app started, or it has already finished")
        }
        if let error = params["error"] {
            if error == "access_denied" { throw AtprotoError.cancelled }
            throw AtprotoError.xrpc(XRPCError(status: 400, error: error, message: params["error_description"] ?? ""))
        }
        if let iss = params["iss"] {
            guard iss == p.server.issuer else { throw AtprotoError.invalid("the sign-in came back from \(iss), not \(p.server.issuer)") }
        } else if p.server.authorization_response_iss_parameter_supported == true {
            throw AtprotoError.invalid("the sign-in came back without saying where from")
        }
        guard let code = params["code"] else { throw AtprotoError.invalid("the sign-in came back with no code") }

        let server = OAuthServer(metadata: p.server, client: client, dpop: p.dpop, nonces: p.nonces, network: network)
        let token = try await server.token([
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", p.verifier),
            ("redirect_uri", p.redirectURI),
        ])
        let did = token.sub!
        let stored: StoredSession
        do {
            let (pds, handle) = try await OAuthDiscovery.verifyIssuer(p.server.issuer, for: did, resolver: resolver, network: network)
            stored = StoredSession(
                did: did, handle: handle, pds: pds, clientID: client.clientID, server: p.server, dpopKey: p.dpop.key.rawRepresentation,
                accessToken: token.access_token, refreshToken: token.refresh_token, expiresAt: token.expires_in.map { Date().addingTimeInterval($0) },
                scope: token.scope ?? "")
            try store.save(JSONEncoder().encode(stored))
        } catch {
            await server.revoke(token.refresh_token ?? token.access_token)
            throw error
        }
        return try session(stored, nonces: p.nonces)
    }

    // MARK: - Waiting for the browser

    /// Takes a URL the app was opened with (SwiftUI's `onOpenURL`, or the app
    /// delegate's). Returns whether it was a sign-in coming back, which
    /// `signInWithBrowser(_:)` then finishes.
    @discardableResult
    public func handleRedirect(_ url: URL) -> Bool {
        guard let state = url.redirectParameters["state"] else { return false }
        let (known, waiter) = pending.withLock { pending -> (Bool, CheckedContinuation<URL, Error>?) in
            guard let p = pending[state] else { return (false, nil) }
            pending[state]?.waiter = nil
            if p.waiter == nil { pending[state]?.arrived = url }
            return (true, p.waiter)
        }
        waiter?.resume(returning: url)
        return known
    }

    /// Waits for `handleRedirect` to get the URL for `request`.
    func redirect(for request: SignInRequest) async throws -> URL {
        let state = request.state
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                let arrived = pending.withLock { pending -> Result<URL, Error>? in
                    guard let p = pending[state], !Task.isCancelled else { return .failure(AtprotoError.cancelled) }
                    if let url = p.arrived { return .success(url) }
                    pending[state]?.waiter = continuation
                    return nil
                }
                if let arrived { continuation.resume(with: arrived) }
            }
        } onCancel: {
            cancel(request)
        }
    }

    /// Gives up on a sign-in that was started.
    public func cancel(_ request: SignInRequest) {
        let removed = pending.withLock { $0.removeValue(forKey: request.state) }
        removed?.waiter?.resume(throwing: AtprotoError.cancelled)
    }
}
