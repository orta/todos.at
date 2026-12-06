import Foundation

/// attodo on atproto: its space types and OAuth scopes (SPEC §3).
public enum Atproto {
    /// Each account's own to-dos: one per account, `literal:self`.
    public static let personalSpaceType = "at.todos.personalSpace"
    /// A list shared through a group.
    public static let sharedSpaceType = "at.todos.sharedSpace"

    /// The OAuth scopes an attodo app asks for (SPEC §3.5): creating, reading
    /// and writing the personal space, and the shared spaces of the user's
    /// groups.
    public static let scope = [
        "atproto",
        "space:\(personalSpaceType)?manage=create",
        "space:\(personalSpaceType)",
        "space:\(sharedSpaceType)?authority=*",
    ].joined(separator: " ")

    /// The personal space of `did`.
    public static func personalSpace(of did: String) -> String {
        "at:space/\(did)/\(personalSpaceType)/self"
    }

    /// The DID that holds a space: `at:space/<authority>/<type>/<key>`.
    static func authority(of space: String) throws -> String {
        let parts = space.split(separator: "/", omittingEmptySubsequences: false)
        guard parts.count == 4, parts[0] == "at:space", parts[1].hasPrefix("did:") else { throw AtprotoError.invalid("not a space: \(space)") }
        return String(parts[1])
    }
}

extension AtprotoSession {
    /// Every space of `type` the account holds or has written to
    /// (`com.atproto.space.listSpaces`), or only those whose authority is
    /// `authority`. Listing every authority's needs `authority=*` for the
    /// type in the session's scope, as the shared space grant has; the
    /// personal space grant covers only the account's own (SPEC §3.5).
    public func spaces(ofType type: String, authority: String? = nil) async throws -> [String] {
        struct Page: Decodable {
            struct Space: Decodable { var space: String }
            var spaces: [Space]
            var cursor: String?
        }
        var out: [String] = []
        var cursor: String? = nil
        repeat {
            let (data, response) = try await xrpc("com.atproto.space.listSpaces", [("spaceType", type), ("spaceDid", authority), ("limit", "100"), ("cursor", cursor)])
            let page = try XRPC.decode(Page.self, data, response)
            out += page.spaces.map(\.space)
            if page.spaces.isEmpty || page.cursor == cursor { break }
            cursor = page.cursor
        } while cursor != nil
        return out
    }

    /// The account's personal space, created if it has none. Another device
    /// creating it first counts as success (SPEC §3.1).
    public func personalSpace() async throws -> String {
        let ref = Atproto.personalSpace(of: did)
        if try await spaces(ofType: Atproto.personalSpaceType, authority: did).contains(ref) { return ref }
        struct Policy: Encodable {
            let type = "com.atproto.personalspace.policy"
            enum CodingKeys: String, CodingKey { case type = "$type" }
        }
        struct Create: Encodable {
            let spaceType = Atproto.personalSpaceType
            let skey = "self"
            let policy = Policy()
        }
        let (data, response) = try await xrpc("com.atproto.space.createSpace", body: try JSONEncoder().encode(Create()))
        if !(200..<300).contains(response.statusCode) {
            let error = XRPCError.from(response, data)
            if error.error != "SpaceAlreadyExists" { throw AtprotoError.xrpc(error) }
        }
        return ref
    }

    /// The shared lists the account has joined (SPEC §3.3).
    public func joinedSharedSpaces() async throws -> [String] {
        try await spaces(ofType: Atproto.sharedSpaceType)
    }
}
