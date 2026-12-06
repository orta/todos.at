// The space cryptography against @atproto/space's own: key shares, MACs and
// request signatures it made (Vectors/space.json, from make-vectors.mjs).
import Attodo
import CryptoKit
import Foundation
import Testing

@testable import AttodoAtproto

struct Vectors: Decodable {
    struct KEM: Decodable {
        var authorPrivateKey: String
        var authorDidKey: String
        var keyShare: String
        var sharedSecret: String
    }
    struct Record: Decodable {
        var uri: String
        var cid: String
    }
    struct Credential: Decodable {
        var keyDid: String
        var headers: [String: String]
    }
    var kem: KEM
    var commitMacRequest: String
    var recordMacRequest: String
    var commit: Commit
    var commitMacHeaders: [String: String]
    var record: Record
    var recordMacHeaders: [String: String]
    var credential: Credential

    static func load() throws -> Vectors {
        let url = try #require(Bundle.module.url(forResource: "space", withExtension: "json", subdirectory: "Vectors"))
        return try JSONDecoder().decode(Vectors.self, from: Data(contentsOf: url))
    }
}

extension Data {
    init(hex: String) {
        var bytes: [UInt8] = []
        var chars = hex.makeIterator()
        while let a = chars.next(), let b = chars.next() { bytes.append(UInt8(String([a, b]), radix: 16)!) }
        self.init(bytes)
    }
}

extension MACKey {
    init(_ v: Vectors) {
        self.init(keyShare: v.kem.keyShare, secret: SymmetricKey(data: Data(hex: v.kem.sharedSecret)))
    }
}

@Suite struct SpaceCrypto {
    let v: Vectors

    init() throws {
        v = try Vectors.load()
    }

    @Test func didKeysMatch() throws {
        let author = try P256.KeyAgreement.PrivateKey(rawRepresentation: Data(hex: v.kem.authorPrivateKey))
        #expect(DidKey.format(author.publicKey) == v.kem.authorDidKey)
        #expect(try DidKey.p256(v.kem.authorDidKey).rawRepresentation == author.publicKey.rawRepresentation)
        // A DID document's Multikey is the did:key without its prefix.
        let multibase = String(v.kem.authorDidKey.dropFirst("did:key:".count))
        #expect(try DidKey.fromVerificationMethod(type: "Multikey", publicKeyMultibase: multibase) == v.kem.authorDidKey)
        let bare = "z" + Base58.encode(author.publicKey.compressedRepresentation)
        #expect(try DidKey.fromVerificationMethod(type: "EcdsaSecp256r1VerificationKey2019", publicKeyMultibase: bare) == v.kem.authorDidKey)
    }

    /// CryptoKit's HPKE gives the secret @atproto/space derives by hand.
    @Test func keySharesAgree() throws {
        let author = try P256.KeyAgreement.PrivateKey(rawRepresentation: Data(hex: v.kem.authorPrivateKey))
        let share = try DidKey.p256(v.kem.keyShare)
        let recipient = try HPKE.Recipient(
            privateKey: author, ciphersuite: SpaceMAC.suite, info: SpaceMAC.info, encapsulatedKey: share.x963Representation)
        let secret = try recipient.exportSecret(context: Data(), outputByteCount: 32)
        #expect(secret.withUnsafeBytes { Data($0) } == Data(hex: v.kem.sharedSecret))

        // And a share made here, the other way.
        let mine = try SpaceMAC.encapsulate(to: author.publicKey)
        let back = try HPKE.Recipient(
            privateKey: author, ciphersuite: SpaceMAC.suite, info: SpaceMAC.info, encapsulatedKey: try DidKey.p256(mine.keyShare).x963Representation)
        #expect(try back.exportSecret(context: Data(), outputByteCount: 32) == mine.secret)
    }

    @Test func asksForMACsAsTheReferenceDoes() {
        #expect(SpaceMAC.request(.commit, keyShare: v.kem.keyShare) == v.commitMacRequest)
        #expect(SpaceMAC.request(.record, keyShare: v.kem.keyShare) == v.recordMacRequest)
    }

    @Test func checksACommitMAC() throws {
        let headers = v.commitMacHeaders
        try SpaceMAC.verify(v.commit, key: MACKey(v)) { headers[$0] }

        var other = v.commit
        other.rev = "3mwcj3b6uak2g"
        #expect(throws: MACFailure.self) { try SpaceMAC.verify(other, key: MACKey(v)) { headers[$0] } }
        other = v.commit
        other.data = Bytes(Data(count: 32))
        #expect(throws: MACFailure.self) { try SpaceMAC.verify(other, key: MACKey(v)) { headers[$0] } }

        let wrongSecret = MACKey(keyShare: v.kem.keyShare, secret: SymmetricKey(data: Data(count: 32)))
        #expect(throws: MACFailure.self) { try SpaceMAC.verify(v.commit, key: wrongSecret) { headers[$0] } }
        let wrongShare = MACKey(keyShare: v.kem.authorDidKey, secret: MACKey(v).secret)
        #expect(throws: MACFailure.self) { try SpaceMAC.verify(v.commit, key: wrongShare) { headers[$0] } }
        #expect(throws: MACFailure.self) { try SpaceMAC.verify(v.commit, key: MACKey(v)) { $0 == "signature" ? nil : headers[$0] } }
    }

    @Test func checksARecordMAC() throws {
        let headers = v.recordMacHeaders
        try SpaceMAC.verifyRecord(uri: v.record.uri, cid: v.record.cid, key: MACKey(v)) { headers[$0] }
        #expect(throws: MACFailure.self) {
            try SpaceMAC.verifyRecord(uri: v.record.uri, cid: "bafyreib2rxk3rybk3aobmv5cjuql3bm2twh4jo5uxgf5oqemoea5nqebve", key: MACKey(v)) { headers[$0] }
        }
        // A commit MAC doesn't pass for a record.
        let commitHeaders = v.commitMacHeaders
        #expect(throws: MACFailure.self) { try SpaceMAC.verifyRecord(uri: v.record.uri, cid: v.record.cid, key: MACKey(v)) { commitHeaders[$0] } }
    }

    /// A request signature covers what the reference's does: its signature
    /// checks out against the base made here.
    @Test func signsCredentialUsesAsTheReferenceDoes() throws {
        let reference = v.credential.headers
        let credential = String(reference["authorization"]!.dropFirst("Atproto-Space-Credential ".count))
        let key = P256.Signing.PrivateKey()
        let mine = try CredentialSignature.headers(credential: credential, audience: reference["atproto-space-audience"]!, key: key)
        #expect(mine["Authorization"] == reference["authorization"])
        #expect(mine["Signature-Input"] == reference["signature-input"])

        let params = String(reference["signature-input"]!.dropFirst("sig=".count))
        let base = HTTPSignature.base(CredentialSignature.components, [reference["authorization"]!, reference["atproto-space-audience"]!], params)
        let signed = try SF.parseDictionary(reference["signature"]!)
        guard case .item(let item)? = signed[member: "sig"], case .bytes(let raw) = item.value else { Issue.record("no signature"); return }
        let referenceKey = try P256.Signing.PublicKey(compressedRepresentation: DidKey.p256(v.credential.keyDid).compressedRepresentation)
        #expect(referenceKey.isValidSignature(try P256.Signing.ECDSASignature(rawRepresentation: raw), for: base))

        guard case .item(let mineItem)? = try SF.parseDictionary(mine["Signature"]!)[member: "sig"], case .bytes(let mineRaw) = mineItem.value else {
            Issue.record("no signature")
            return
        }
        #expect(key.publicKey.isValidSignature(try P256.Signing.ECDSASignature(rawRepresentation: mineRaw), for: base))
    }
}

@Suite struct Encodings {
    @Test func structuredFieldsRoundTrip() throws {
        for text in [
            #"mac=("atproto-space-commit";sf);keyid="did:key:z";tag="atproto-space-commit""#,
            #"ver=1, repo="did:plc:alice", data=:AAEC:, ok, n=-42;a;b=?0, l=(a "b" :AA==:);x=1.5"#,
            #"a="quote \" and \\ slash""#,
        ] {
            #expect(SF.serialize(try SF.parseDictionary(text)) == text)
        }
        // Whitespace and a later duplicate, as RFC 8941 parses them.
        #expect(SF.serialize(try SF.parseDictionary("a=1 ,\tb=2, a=3")) == "a=3, b=2")
        for bad in ["a=", "a=(1", #"a="x"#, "A=1", "a=1,", "a=:!!:", "a=1 b=2"] {
            #expect(throws: SFError.self, "\(bad)") { try SF.parseDictionary(bad) }
        }
    }

    @Test func base58RoundTrips() {
        for bytes in [Data(), Data([0]), Data([0, 0, 1]), Data([0x80, 0x24]) + Data(repeating: 0xff, count: 33), Data.random(40)] {
            #expect(Base58.decode(Base58.encode(bytes)) == bytes)
        }
        #expect(Base58.encode(Data("hello world".utf8)) == "StV1DL6CwTryKyV")
        #expect(Base58.decode("0OIl") == nil)
    }

    @Test func formsAndRedirects() {
        #expect(FormEncoding.escape("space:at.todos.sharedSpace?authority=*") == "space%3Aat.todos.sharedSpace%3Fauthority%3D*")
        #expect(FormEncoding.escape("a b+c/d") == "a+b%2Bc%2Fd")
        let url = URL(string: "io.orta:/ortodos/oauth?state=a%2Bb&code=c+d&iss=https%3A%2F%2Fbsky.social")!
        #expect(url.redirectParameters == ["state": "a+b", "code": "c d", "iss": "https://bsky.social"])
        let fragment = URL(string: "io.orta:/ortodos/oauth#state=s&code=c")!
        #expect(fragment.redirectParameters == ["state": "s", "code": "c"])
    }

    @Test func spaceTIDs() {
        #expect(SpaceTransport.isTID("3mwcj3b6uak2f"))
        #expect(!SpaceTransport.isTID("3mwcj3b6uak2"))
        #expect(!SpaceTransport.isTID("kmwcj3b6uak2f"))
        #expect(!SpaceTransport.isTID("10"))
    }

    @Test func handles() {
        #expect(IdentityResolver.isHandle("orta.io"))
        #expect(IdentityResolver.isHandle("alice.bsky.social"))
        #expect(!IdentityResolver.isHandle("localhost"))
        #expect(!IdentityResolver.isHandle("-a.com"))
        #expect(!IdentityResolver.isHandle("a.1com"))
    }
}
