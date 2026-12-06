import CryptoKit
import Foundation

// atproto OAuth for a public native client: PAR, PKCE (S256) and DPoP-bound
// tokens (ES256), with the issuer checked against the account's PDS each
// time a token arrives. As @atproto/oauth-client does it.

/// The app as an OAuth client: where its metadata lives, where the
/// authorization server sends the person back to, and what it asks for.
public struct OAuthClient: Sendable, Hashable {
    /// The URL of the client metadata document, or a loopback client's id.
    public var clientID: String
    /// Where the authorization server sends the browser back to: a custom
    /// scheme that is the client id's host reversed (`io.example:/oauth`),
    /// or, for a loopback client, `http://127.0.0.1/callback`.
    public var redirectURI: String
    /// The scopes asked for, space-separated.
    public var scope: String

    /// A client whose metadata document the app hosts at `metadataURL`. Write
    /// it with `metadataJSON(clientName:clientURI:)`.
    public static func hosted(metadataURL: String, redirectURI: String, scope: String = Atproto.scope) -> OAuthClient {
        OAuthClient(clientID: metadataURL, redirectURI: redirectURI, scope: scope)
    }

    /// A development client, which needs nothing hosted: the browser comes
    /// back to a server the app runs on 127.0.0.1 for the length of the
    /// sign-in (RFC 8252). Authorization servers keep its sessions short, and
    /// a sandboxed Mac app needs the `com.apple.security.network.server`
    /// entitlement for it.
    public static func loopback(scope: String = Atproto.scope) -> OAuthClient {
        let redirect = "http://127.0.0.1/callback"
        let id = "http://localhost?" + FormEncoding.encode([("scope", scope), ("redirect_uri", redirect)])
        return OAuthClient(clientID: id, redirectURI: redirect, scope: scope)
    }

    public var isLoopback: Bool { clientID == "http://localhost" || clientID.hasPrefix("http://localhost?") }

    /// The redirect's scheme, as `ASWebAuthenticationSession` wants it.
    public var callbackScheme: String { URL(string: redirectURI)?.scheme ?? "" }

    /// The client metadata document to host at `clientID`.
    public func metadataJSON(clientName: String, clientURI: String? = nil, logoURI: String? = nil, policyURI: String? = nil, tosURI: String? = nil) -> String {
        var metadata: [String: Any] = [
            "client_id": clientID,
            "client_name": clientName,
            "application_type": "native",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "redirect_uris": [redirectURI],
            "scope": scope,
            "token_endpoint_auth_method": "none",
            "dpop_bound_access_tokens": true,
        ]
        metadata["client_uri"] = clientURI
        metadata["logo_uri"] = logoURI
        metadata["policy_uri"] = policyURI
        metadata["tos_uri"] = tosURI
        let data = try! JSONSerialization.data(withJSONObject: metadata, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes])
        return String(decoding: data, as: UTF8.self) + "\n"
    }
}

// MARK: - JWTs and DPoP

enum JWT {
    static func sign(header: [String: Any], payload: [String: Any], key: P256.Signing.PrivateKey) throws -> String {
        func part(_ json: [String: Any]) throws -> String {
            try JSONSerialization.data(withJSONObject: json, options: [.sortedKeys, .withoutEscapingSlashes]).base64URL
        }
        let input = try part(header) + "." + part(payload)
        let signature = try key.signature(for: Data(input.utf8)).rawRepresentation
        return input + "." + signature.base64URL
    }

    /// A JWT's payload, unverified.
    static func payload(_ jwt: String) -> [String: Any]? {
        let parts = jwt.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 3, let data = Data(anyBase64: String(parts[1])) else { return nil }
        return try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    }
}

/// The key a session's tokens are bound to (RFC 9449).
struct DPoPKey: Sendable {
    let key: P256.Signing.PrivateKey

    init(_ key: P256.Signing.PrivateKey = P256.Signing.PrivateKey()) {
        self.key = key
    }

    var jwk: [String: String] {
        let point = key.publicKey.x963Representation
        return ["kty": "EC", "crv": "P-256", "x": point[1..<33].base64URL, "y": point[33..<65].base64URL]
    }

    func proof(method: String, url: URL, nonce: String?, accessToken: String?) throws -> String {
        var htu = url.absoluteString
        if let i = htu.firstIndex(where: { $0 == "?" || $0 == "#" }) { htu = String(htu[..<i]) }
        var payload: [String: Any] = [
            "jti": Data.random(16).base64URL,
            "htm": method,
            "htu": htu,
            "iat": Int(Date().timeIntervalSince1970),
        ]
        payload["nonce"] = nonce
        payload["ath"] = accessToken.map { Data($0.utf8).sha256.base64URL }
        return try JWT.sign(header: ["typ": "dpop+jwt", "alg": "ES256", "jwk": jwk], payload: payload, key: key)
    }
}

/// The latest DPoP nonce from each origin.
final class DPoPNonces: Sendable {
    private let nonces = Locked<[String: String]>([:])

    subscript(origin: String) -> String? {
        get { nonces.withLock { $0[origin] } }
        set { nonces.withLock { $0[origin] = newValue } }
    }
}

extension AtprotoNetwork {
    /// Sends a request with a DPoP proof, and once more with a fresh nonce
    /// when the server asks for one.
    func sendDPoP(_ request: URLRequest, key: DPoPKey, nonces: DPoPNonces, accessToken: String?, authServer: Bool) async throws -> (Data, HTTPURLResponse) {
        guard let url = request.url else { throw AtprotoError.invalid("a request with no URL") }
        let origin = url.origin
        let method = request.httpMethod ?? "GET"
        func attempt(_ nonce: String?) async throws -> (Data, HTTPURLResponse) {
            var r = request
            r.setValue(try key.proof(method: method, url: url, nonce: nonce, accessToken: accessToken), forHTTPHeaderField: "DPoP")
            if let accessToken { r.setValue("DPoP \(accessToken)", forHTTPHeaderField: "Authorization") }
            return try await send(r)
        }
        let sent = nonces[origin]
        let (data, response) = try await attempt(sent)
        guard let next = response.value(forHTTPHeaderField: "DPoP-Nonce"), next != sent else { return (data, response) }
        nonces[origin] = next
        let useNonce: Bool
        if authServer {
            useNonce = response.statusCode == 400 && (try? JSONDecoder().decode([String: String?].self, from: data))?["error"] == "use_dpop_nonce"
        } else {
            let challenge = response.value(forHTTPHeaderField: "WWW-Authenticate") ?? ""
            useNonce = response.statusCode == 401 && challenge.hasPrefix("DPoP") && challenge.contains("error=\"use_dpop_nonce\"")
        }
        guard useNonce else { return (data, response) }
        let (retried, retriedResponse) = try await attempt(next)
        if let n = retriedResponse.value(forHTTPHeaderField: "DPoP-Nonce") { nonces[origin] = n }
        return (retried, retriedResponse)
    }
}

// MARK: - Servers

/// What an authorization server says of itself (RFC 8414), as far as it's used.
struct AuthorizationServerMetadata: Codable, Sendable, Hashable {
    var issuer: String
    var authorization_endpoint: String
    var token_endpoint: String
    var pushed_authorization_request_endpoint: String?
    var revocation_endpoint: String?
    var dpop_signing_alg_values_supported: [String]?
    var authorization_response_iss_parameter_supported: Bool?
    var client_id_metadata_document_supported: Bool?
    var protected_resources: [String]?
}

struct ProtectedResourceMetadata: Decodable {
    var resource: String
    var authorization_servers: [String]?
}

struct TokenResponse: Decodable {
    var access_token: String
    var token_type: String
    var expires_in: Double?
    var refresh_token: String?
    var scope: String?
    var sub: String?
}

enum OAuthDiscovery {
    /// The authorization server of a PDS, through its protected resource metadata.
    static func authorizationServer(forPDS pds: URL, network: AtprotoNetwork) async throws -> AuthorizationServerMetadata {
        let origin = pds.origin
        guard let url = URL(string: origin + "/.well-known/oauth-protected-resource") else { throw AtprotoError.invalid("bad PDS URL \(pds)") }
        let resource = try await network.getJSON(ProtectedResourceMetadata.self, url)
        guard resource.resource == origin else { throw AtprotoError.invalid("\(origin) describes itself as \(resource.resource)") }
        guard let servers = resource.authorization_servers, servers.count == 1 else {
            throw AtprotoError.invalid("\(origin) doesn't name one authorization server")
        }
        let metadata = try await authorizationServer(issuer: servers[0], network: network)
        if let protected = metadata.protected_resources, !protected.contains(resource.resource) {
            throw AtprotoError.invalid("\(origin) isn't protected by \(servers[0])")
        }
        return metadata
    }

    static func authorizationServer(issuer: String, network: AtprotoNetwork) async throws -> AuthorizationServerMetadata {
        guard let base = URL(string: issuer), base.scheme == "https" || network.allowHTTP else { throw AtprotoError.invalid("bad issuer \(issuer)") }
        let metadata = try await network.getJSON(AuthorizationServerMetadata.self, URL(string: base.origin + "/.well-known/oauth-authorization-server")!)
        // Against mix-up attacks.
        guard metadata.issuer == issuer else { throw AtprotoError.invalid("\(issuer) describes itself as \(metadata.issuer)") }
        return metadata
    }

    /// The authorization server for an entryway or PDS URL: as a PDS first, then as an issuer.
    static func authorizationServer(forService service: URL, network: AtprotoNetwork) async throws -> AuthorizationServerMetadata {
        do {
            return try await authorizationServer(forPDS: service, network: network)
        } catch {
            if let metadata = try? await authorizationServer(issuer: service.origin, network: network) { return metadata }
            throw error
        }
    }

    /// Checks that `did`'s PDS is protected by `issuer`, and returns the PDS.
    /// A token's `sub` means nothing until this passes.
    static func verifyIssuer(_ issuer: String, for did: String, resolver: IdentityResolver, network: AtprotoNetwork) async throws -> (pds: URL, handle: String?) {
        let document = try await resolver.document(did, fresh: true)
        guard let pds = document.pds else { throw AtprotoError.invalid("\(did) has no PDS") }
        let metadata = try await authorizationServer(forPDS: pds, network: network)
        guard metadata.issuer == issuer else { throw AtprotoError.invalid("\(did) isn't an account of \(issuer)") }
        var handle: String? = nil
        if let claimed = document.claimedHandle, (try? await resolver.did(forHandle: claimed)) == did { handle = claimed }
        return (pds, handle)
    }
}

/// Requests to an authorization server, as one client with one DPoP key.
struct OAuthServer: Sendable {
    let metadata: AuthorizationServerMetadata
    let client: OAuthClient
    let dpop: DPoPKey
    let nonces: DPoPNonces
    let network: AtprotoNetwork

    func post(_ endpoint: String, _ form: [(String, String)]) async throws -> Data {
        guard let url = URL(string: endpoint) else { throw AtprotoError.invalid("bad endpoint \(endpoint)") }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.httpBody = Data(FormEncoding.encode(form + [("client_id", client.clientID)]).utf8)
        let (data, response) = try await network.sendDPoP(request, key: dpop, nonces: nonces, accessToken: nil, authServer: true)
        guard (200..<300).contains(response.statusCode) else { throw AtprotoError.xrpc(XRPCError.from(response, data)) }
        return data
    }

    func pushAuthorizationRequest(_ params: [(String, String)]) async throws -> URL {
        guard let par = metadata.pushed_authorization_request_endpoint else {
            throw AtprotoError.invalid("\(metadata.issuer) doesn't take pushed authorization requests")
        }
        struct PARResponse: Decodable { var request_uri: String }
        let answer = try JSONDecoder().decode(PARResponse.self, from: try await post(par, params))
        guard var parts = URLComponents(string: metadata.authorization_endpoint), parts.scheme == "https" || (network.allowHTTP && parts.scheme == "http") else {
            throw AtprotoError.invalid("bad authorization endpoint \(metadata.authorization_endpoint)")
        }
        parts.percentEncodedQuery = FormEncoding.encode([("client_id", client.clientID), ("request_uri", answer.request_uri)])
        return parts.url!
    }

    func token(_ form: [(String, String)]) async throws -> TokenResponse {
        let data = try await post(metadata.token_endpoint, form)
        let token: TokenResponse
        do {
            token = try JSONDecoder().decode(TokenResponse.self, from: data)
        } catch {
            throw AtprotoError.invalid("\(metadata.issuer) answered with an unexpected token response: \(error)")
        }
        guard token.token_type.lowercased() == "dpop" else { throw AtprotoError.invalid("\(metadata.issuer) issued a \(token.token_type) token, not DPoP") }
        guard let sub = token.sub, sub.hasPrefix("did:") else { throw AtprotoError.invalid("\(metadata.issuer)'s token names no account") }
        guard (token.scope ?? "").split(separator: " ").contains("atproto") else { throw AtprotoError.invalid("\(metadata.issuer)'s token isn't for atproto") }
        return token
    }

    func revoke(_ token: String) async {
        guard let endpoint = metadata.revocation_endpoint else { return }
        _ = try? await post(endpoint, [("token", token)])
    }
}

enum PKCE {
    static func make() -> (verifier: String, challenge: String) {
        let verifier = Data.random(32).base64URL
        return (verifier, Data(verifier.utf8).sha256.base64URL)
    }
}
