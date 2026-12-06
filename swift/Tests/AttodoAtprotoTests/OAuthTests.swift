// Signing in and staying signed in, against a fake authorization server and
// PDS that check what a real one checks: PAR, PKCE, DPoP proofs and nonces,
// the issuer, and single-use refresh tokens.
import CryptoKit
import Foundation
import Testing

@testable import AttodoAtproto

let carol = plc("carol")
let client = OAuthClient.hosted(metadataURL: "https://app.example/oauth-client-metadata.json", redirectURI: "com.example.app:/oauth")

/// One authorization server (`https://auth.example`) for one PDS
/// (`https://pds.example`), which hosts carol (`@carol.example`).
actor FakeOAuth {
    struct Grant {
        var challenge: String
        var redirectURI: String
        var thumbprint: String
        var code: String?
    }

    private var grants: [String: Grant] = [:]  // by request_uri
    private var issued = 0
    private(set) var access: String?
    private(set) var refresh: String?
    private(set) var revoked: [String] = []
    private(set) var parParams: [String: String] = [:]
    private(set) var pdsRequests = 0
    private var serverNonce = "server-nonce-1"
    private var pdsNonce = "pds-nonce-1"
    private var thumbprint: String?
    /// Refuse the next PDS request's token, as if it expired early.
    var expireNext = false
    /// Refuse refreshes, as if the grant was revoked.
    var refuseRefresh = false

    func set(expireNext: Bool) { self.expireNext = expireNext }
    func set(refuseRefresh: Bool) { self.refuseRefresh = refuseRefresh }

    var network: AtprotoNetwork {
        AtprotoNetwork(fetch: { request in try await self.handle(request) })
    }

    func handle(_ request: URLRequest) throws -> (Data, HTTPURLResponse) {
        let url = request.url!
        switch (url.host!, url.path) {
        case ("plc.directory", "/\(carol)"):
            return json([
                "id": carol, "alsoKnownAs": ["at://carol.example"],
                "service": [["id": "#atproto_pds", "type": "AtprotoPersonalDataServer", "serviceEndpoint": "https://pds.example"]],
            ])
        case ("carol.example", "/.well-known/atproto-did"):
            return (Data(carol.utf8), response(url, 200))
        case ("pds.example", "/.well-known/oauth-protected-resource"):
            return json(["resource": "https://pds.example", "authorization_servers": ["https://auth.example"]])
        case ("auth.example", "/.well-known/oauth-authorization-server"):
            return json([
                "issuer": "https://auth.example",
                "authorization_endpoint": "https://auth.example/oauth/authorize",
                "token_endpoint": "https://auth.example/oauth/token",
                "pushed_authorization_request_endpoint": "https://auth.example/oauth/par",
                "revocation_endpoint": "https://auth.example/oauth/revoke",
                "dpop_signing_alg_values_supported": ["ES256"],
                "authorization_response_iss_parameter_supported": true,
                "client_id_metadata_document_supported": true,
            ])
        case ("auth.example", _):
            return try authServer(request)
        case ("pds.example", _):
            return try pds(request)
        default:
            return (Data(), response(url, 404))
        }
    }

    /// Where the person's browser would be sent back to, once they approved.
    func approve(_ authorizationURL: URL, state: String? = nil) throws -> URL {
        let params = authorizationURL.redirectParameters
        #expect(params["client_id"] == client.clientID)
        let requestURI = try #require(params["request_uri"])
        var grant = try #require(grants[requestURI])
        let code = "code-\(requestURI)"
        grant.code = code
        grants[requestURI] = grant
        var back = URLComponents(string: grant.redirectURI)!
        back.queryItems = [
            URLQueryItem(name: "state", value: state ?? parParams["state"]), URLQueryItem(name: "code", value: code),
            URLQueryItem(name: "iss", value: "https://auth.example"),
        ]
        return back.url!
    }

    private func authServer(_ request: URLRequest) throws -> (Data, HTTPURLResponse) {
        let url = request.url!
        let form = URL(string: "x:?" + String(decoding: request.httpBody ?? Data(), as: UTF8.self))!.redirectParameters
        #expect(request.httpMethod == "POST")
        #expect(form["client_id"] == client.clientID)
        let proof = try checkProof(request, accessToken: nil)
        guard proof.nonce == serverNonce else {
            return json(["error": "use_dpop_nonce"], status: 400, headers: ["DPoP-Nonce": serverNonce])
        }
        switch url.path {
        case "/oauth/par":
            parParams = form
            #expect(form["code_challenge_method"] == "S256")
            #expect(form["response_type"] == "code")
            issued += 1
            let requestURI = "urn:ietf:params:oauth:request_uri:req-\(issued)"
            grants[requestURI] = Grant(challenge: form["code_challenge"]!, redirectURI: form["redirect_uri"]!, thumbprint: proof.thumbprint)
            return json(["request_uri": requestURI, "expires_in": 300], status: 201)
        case "/oauth/token" where form["grant_type"] == "authorization_code":
            guard let (uri, grant) = grants.first(where: { $0.value.code == form["code"] }) else { return json(["error": "invalid_grant"], status: 400) }
            grants[uri] = nil
            #expect(Data(form["code_verifier"]!.utf8).sha256.base64URL == grant.challenge)
            #expect(form["redirect_uri"] == grant.redirectURI)
            #expect(proof.thumbprint == grant.thumbprint, "the token is bound to the key that asked for it")
            thumbprint = proof.thumbprint
            return issue()
        case "/oauth/token" where form["grant_type"] == "refresh_token":
            guard !refuseRefresh, form["refresh_token"] == refresh, proof.thumbprint == thumbprint else {
                return json(["error": "invalid_grant", "error_description": "refresh token replayed or revoked"], status: 400)
            }
            return issue()
        case "/oauth/revoke":
            revoked.append(form["token"]!)
            return json([:])
        default:
            return (Data(), response(url, 404))
        }
    }

    private func issue() -> (Data, HTTPURLResponse) {
        issued += 1
        access = "at-\(issued)"
        refresh = "rt-\(issued)"
        return json(["access_token": access!, "token_type": "DPoP", "expires_in": 3600, "refresh_token": refresh!, "scope": Atproto.scope, "sub": carol])
    }

    private func pds(_ request: URLRequest) throws -> (Data, HTTPURLResponse) {
        pdsRequests += 1
        let authorization = request.value(forHTTPHeaderField: "Authorization") ?? ""
        let token = String(authorization.dropFirst("DPoP ".count))
        let proof = try checkProof(request, accessToken: token)
        guard proof.nonce == pdsNonce else {
            return json(["error": "use_dpop_nonce"], status: 401, headers: ["DPoP-Nonce": pdsNonce, "WWW-Authenticate": #"DPoP error="use_dpop_nonce""#])
        }
        if expireNext || token != access || proof.thumbprint != thumbprint {
            expireNext = false
            return json(["error": "invalid_token"], status: 401, headers: ["WWW-Authenticate": #"DPoP error="invalid_token""#])
        }
        #expect(request.url!.path == "/xrpc/com.atproto.space.listSpaces")
        let type = request.url!.redirectParameters["spaceType"]
        return json(["spaces": type == Atproto.personalSpaceType ? [["space": Atproto.personalSpace(of: carol)]] : []])
    }

    /// Checks a DPoP proof's signature and claims; returns its nonce and key.
    private func checkProof(_ request: URLRequest, accessToken: String?) throws -> (nonce: String?, thumbprint: String) {
        let proof = try #require(request.value(forHTTPHeaderField: "DPoP"))
        let parts = proof.split(separator: ".").map(String.init)
        let header = try #require(try JSONSerialization.jsonObject(with: Data(anyBase64: parts[0])!) as? [String: Any])
        let payload = try #require(JWT.payload(proof))
        #expect(header["typ"] as? String == "dpop+jwt")
        #expect(header["alg"] as? String == "ES256")
        let jwk = try #require(header["jwk"] as? [String: String])
        let key = try P256.Signing.PublicKey(x963Representation: Data([4]) + Data(anyBase64: jwk["x"]!)! + Data(anyBase64: jwk["y"]!)!)
        let signature = try P256.Signing.ECDSASignature(rawRepresentation: Data(anyBase64: parts[2])!)
        #expect(key.isValidSignature(signature, for: Data((parts[0] + "." + parts[1]).utf8)))
        var htu = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)!
        htu.query = nil
        #expect(payload["htu"] as? String == htu.url!.absoluteString)
        #expect(payload["htm"] as? String == (request.httpMethod ?? "GET"))
        #expect(payload["jti"] is String)
        #expect(payload["ath"] as? String == accessToken.map { Data($0.utf8).sha256.base64URL })
        return (payload["nonce"] as? String, jwk["x"]! + jwk["y"]!)
    }

    private func response(_ url: URL, _ status: Int, headers: [String: String] = [:]) -> HTTPURLResponse {
        HTTPURLResponse(url: url, statusCode: status, httpVersion: "HTTP/1.1", headerFields: headers)!
    }

    private func json(_ body: Any, status: Int = 200, headers: [String: String] = [:]) -> (Data, HTTPURLResponse) {
        let url = URL(string: "https://example")!
        return (try! JSONSerialization.data(withJSONObject: body), response(url, status, headers: headers.merging(["Content-Type": "application/json"]) { a, _ in a }))
    }
}

@Suite struct OAuth {
    @Test func signsInAndStaysSignedIn() async throws {
        let fake = FakeOAuth()
        let store = MemorySessionStore()
        let auth = AtprotoAuth(client: client, store: store, network: await fake.network)

        let request = try await auth.authorize("@carol.example")
        #expect(request.url.absoluteString.hasPrefix("https://auth.example/oauth/authorize?"))
        #expect(request.callbackScheme == "com.example.app")
        let params = await fake.parParams
        #expect(params["login_hint"] == "carol.example")
        #expect(params["scope"] == Atproto.scope)
        #expect(params["redirect_uri"] == "com.example.app:/oauth")

        let session = try await auth.complete(try await fake.approve(request.url))
        #expect(session.did == carol)
        #expect(session.handle == "carol.example")
        #expect(await session.pds == URL(string: "https://pds.example"))
        #expect(try store.load() != nil)

        // The PDS wants a nonce first, then takes the token.
        #expect(try await session.joinedSharedSpaces() == [])
        #expect(try await session.spaces(ofType: Atproto.personalSpaceType) == [Atproto.personalSpace(of: carol)])

        // A token the PDS refuses is refreshed, once, and the request sent again.
        await fake.set(expireNext: true)
        #expect(try await session.spaces(ofType: Atproto.personalSpaceType).count == 1)
        #expect(await fake.access == "at-3")

        // The refreshed tokens were kept: a later launch picks them up.
        let restored = try #require(AtprotoAuth(client: client, store: store, network: await fake.network).restore())
        #expect(restored.did == carol)
        #expect(try await restored.spaces(ofType: Atproto.personalSpaceType).count == 1)
        // Another client's session isn't this one's to use.
        #expect(AtprotoAuth(client: .loopback(), store: store, network: await fake.network).restore() == nil)

        await session.signOut()
        #expect(await fake.revoked == ["rt-3", "at-3"])
        #expect(try store.load() == nil)
        #expect(await session.hasEnded)
    }

    @Test func endsASessionTheServerNoLongerRefreshes() async throws {
        let fake = FakeOAuth()
        let store = MemorySessionStore()
        let auth = AtprotoAuth(client: client, store: store, network: await fake.network)
        let session = try await auth.complete(try await fake.approve(try await auth.authorize(carol).url))

        await fake.set(refuseRefresh: true)
        await fake.set(expireNext: true)
        await #expect(throws: AtprotoError.self) { try await session.joinedSharedSpaces() }
        #expect(await session.hasEnded)
        #expect(try store.load() == nil)
        var ended = auth.sessionEnded.makeAsyncIterator()
        #expect(await ended.next() == carol)

        // And the transport says so, as an error the engine passes on.
        let answer = try await session.transport.listRepoOps(space: Atproto.personalSpace(of: carol), repo: carol, since: "2222222222222", cursor: nil)
        #expect(answer == .failure(.xrpc(status: 401, error: "SessionEnded", message: "the session for \(carol) has ended")))
    }

    @Test func checksWhereASignInCameBackFrom() async throws {
        let fake = FakeOAuth()
        let auth = AtprotoAuth(client: client, store: MemorySessionStore(), network: await fake.network)

        let request = try await auth.authorize("carol.example")
        let approved = try await fake.approve(request.url)
        await #expect(throws: AtprotoError.self) { try await auth.complete(try await fake.approve(request.url, state: "someone-elses")) }
        var forged = URLComponents(url: approved, resolvingAgainstBaseURL: false)!
        forged.queryItems = forged.queryItems!.map { $0.name == "iss" ? URLQueryItem(name: "iss", value: "https://evil.example") : $0 }
        await #expect(throws: AtprotoError.self) { try await auth.complete(forged.url!) }
        // A sign-in is finished once, whichever way.
        await #expect(throws: AtprotoError.self) { try await auth.complete(approved) }

        let denied = try await auth.authorize("carol.example")
        let state = await fake.parParams["state"]!
        await #expect {
            try await auth.complete(URL(string: "com.example.app:/oauth?state=\(state)&error=access_denied&iss=https%3A%2F%2Fauth.example")!)
        } throws: { error in
            if case AtprotoError.cancelled = error { return true }
            return false
        }
        auth.cancel(denied)
    }

    @Test func waitsForTheBrowserToComeBack() async throws {
        let fake = FakeOAuth()
        let auth = AtprotoAuth(client: client, store: MemorySessionStore(), network: await fake.network)

        let request = try await auth.authorize("carol.example")
        async let redirected = auth.redirect(for: request)
        let back = try await fake.approve(request.url)
        try await Task.sleep(for: .milliseconds(50))
        #expect(!auth.handleRedirect(URL(string: "com.example.app:/oauth?state=unknown&code=x")!))
        #expect(auth.handleRedirect(back))
        #expect(try await redirected == back)
        #expect(try await auth.complete(back).did == carol)

        // Back before anyone waited.
        let early = try await auth.authorize("carol.example")
        let earlyBack = try await fake.approve(early.url)
        #expect(auth.handleRedirect(earlyBack))
        #expect(try await auth.redirect(for: early) == earlyBack)

        // Given up on.
        let abandoned = try await auth.authorize("carol.example")
        let waiting = Task { try await auth.redirect(for: abandoned) }
        try await Task.sleep(for: .milliseconds(50))
        waiting.cancel()
        await #expect(throws: AtprotoError.self) { try await waiting.value }
    }

    @Test func describesItselfAsAClient() throws {
        #expect(
            OAuthClient.loopback().clientID
                == "http://localhost?scope=atproto+space%3Aat.todos.personalSpace%3Fmanage%3Dcreate+space%3Aat.todos.personalSpace+space%3Aat.todos.sharedSpace%3Fauthority%3D*&redirect_uri=http%3A%2F%2F127.0.0.1%2Fcallback",
            "as @atproto/oauth-types builds it")
        #expect(OAuthClient.loopback().isLoopback)
        #expect(!client.isLoopback)

        let metadata = try JSONSerialization.jsonObject(with: Data(client.metadataJSON(clientName: "Example").utf8)) as! [String: Any]
        #expect(metadata["client_id"] as? String == client.clientID)
        #expect(metadata["redirect_uris"] as? [String] == ["com.example.app:/oauth"])
        #expect(metadata["application_type"] as? String == "native")
        #expect(metadata["token_endpoint_auth_method"] as? String == "none")
        #expect(metadata["dpop_bound_access_tokens"] as? Bool == true)
        #expect(metadata["scope"] as? String == Atproto.scope)
    }
}
