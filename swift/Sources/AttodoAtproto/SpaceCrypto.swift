import Attodo
import CryptoKit
import Foundation

// The cryptography of reading a space (proposal 0016, @atproto/space): the
// HTTP message signature (RFC 9421) that presents a space credential, and the
// MACs repo hosts answer with, keyed by HPKE against the repo's
// `#atproto_kem` key.

enum HTTPSignature {
    /// The signature base (RFC 9421 §2.5) for `components`, whose values are
    /// given in order, under the serialized `signatureParams`.
    static func base(_ components: [SFItem], _ values: [String], _ signatureParams: String) -> Data {
        var lines = zip(components, values).map { component, value in
            "\(SF.serialize(component)): \(value.trimmingCharacters(in: .whitespacesAndNewlines))"
        }
        lines.append("\"@signature-params\": \(signatureParams)")
        return Data(lines.joined(separator: "\n").utf8)
    }

    /// A covered component list without its parameters.
    static func format(_ components: [SFItem]) -> String {
        SF.serialize(SFInnerList(items: components))
    }

    /// The one signature tagged `tag` in a message's `Signature-Input` and
    /// `Signature` fields, checked against what it must cover. Labels mean
    /// nothing (RFC 9421 §7.2.5): the tag finds it.
    static func find(
        input: String?, signature: String?, tag: String, components: [SFItem], alg: String, keyID: String
    ) throws -> (signatureParams: String, signature: Data) {
        guard let input, let signature else { throw MACFailure("missing or malformed signature headers") }
        let inputs: SFDictionary
        let signatures: SFDictionary
        do {
            inputs = try SF.parseDictionary(input)
            signatures = try SF.parseDictionary(signature)
        } catch {
            throw MACFailure("missing or malformed signature headers")
        }
        let tagged = inputs.compactMap { label, member -> (String, SFInnerList)? in
            guard case .innerList(let list) = member, list.params[param: "tag"] == .string(tag) else { return nil }
            return (label, list)
        }
        if tagged.count > 1 { throw MACFailure("more than one signature with tag \"\(tag)\"") }
        guard let (label, list) = tagged.first, case .item(let sig)? = signatures[member: label], case .bytes(let bytes) = sig.value,
            sig.params.isEmpty
        else {
            throw MACFailure("missing or malformed signature with tag \"\(tag)\"")
        }
        guard format(list.items) == format(components) else {
            throw MACFailure("signature must cover exactly \(format(components)), in order")
        }
        if let a = list.params[param: "alg"], a != .string(alg) { throw MACFailure("signature algorithm must be \(alg)") }
        if let k = list.params[param: "keyid"], k != .string(keyID) { throw MACFailure("signature keyid does not match the expected key") }
        return (SF.serialize(list), bytes)
    }
}

/// A space credential use: the credential, its audience DID, and a signature
/// over both with the credential's key.
enum CredentialSignature {
    static let tag = "atproto-space-credential"
    static let components = [SFItem(value: .string("authorization")), SFItem(value: .string("atproto-space-audience"))]

    static func headers(credential: String, audience: String, key: P256.Signing.PrivateKey) throws -> [String: String] {
        let authorization = "Atproto-Space-Credential \(credential)"
        let params = SF.serialize(SFInnerList(items: components, params: [("tag", .string(tag))]))
        let base = HTTPSignature.base(components, [authorization, audience], params)
        let signature = try key.signature(for: base).rawRepresentation
        return [
            "Authorization": authorization,
            "Atproto-Space-Audience": audience,
            "Signature-Input": "sig=\(params)",
            "Signature": "sig=:\(signature.base64EncodedString()):",
        ]
    }
}

struct MACFailure: Error, CustomStringConvertible {
    let description: String

    init(_ description: String) {
        self.description = description
    }
}

/// What a response's MAC is checked with: the key share sent, and the
/// secret derived with it.
struct MACKey {
    let keyShare: String
    let secret: SymmetricKey
}

enum SpaceMAC {
    enum Profile: String {
        case commit = "atproto-space-commit"
        case record = "atproto-space-record"

        /// The header the MAC covers, flagged `sf` as a structured field.
        var components: [SFItem] { [SFItem(value: .string(rawValue), params: [("sf", .boolean(true))])] }
    }

    static let suite = HPKE.Ciphersuite(kem: .P256_HKDF_SHA256, kdf: .HKDF_SHA256, aead: .exportOnly)
    static let info = Data("atproto-mac".utf8)

    /// A fresh key share against the author's `#atproto_kem` key, and the
    /// secret it gives: HPKE base mode, then a 32-byte export with an empty
    /// context. Use each once.
    static func encapsulate(to kemKey: P256.KeyAgreement.PublicKey) throws -> MACKey {
        let sender = try HPKE.Sender(recipientKey: kemKey, ciphersuite: suite, info: info)
        let secret = try sender.exportSecret(context: Data(), outputByteCount: 32)
        let share = try P256.KeyAgreement.PublicKey(x963Representation: sender.encapsulatedKey)
        return MACKey(keyShare: DidKey.format(share), secret: secret)
    }

    /// The `Accept-Signature` request header asking for a MAC.
    static func request(_ profile: Profile, keyShare: String) -> String {
        "mac=" + SF.serialize(SFInnerList(items: profile.components, params: [("keyid", .string(keyShare)), ("tag", .string(profile.rawValue))]))
    }

    /// Checks a response's MAC and returns the fields of the header it covers.
    static func verify(_ profile: Profile, key: MACKey, header: (String) -> String?) throws -> SFDictionary {
        let found = try HTTPSignature.find(
            input: header("signature-input"), signature: header("signature"), tag: profile.rawValue,
            components: profile.components, alg: "hmac-sha256", keyID: key.keyShare)
        guard let covered = header(profile.rawValue), let fields = try? SF.parseDictionary(covered) else {
            throw MACFailure("missing or malformed \(profile.rawValue) header")
        }
        // `sf` covers the header as serialized again from its parsed form.
        let base = HTTPSignature.base(profile.components, [SF.serialize(fields)], found.signatureParams)
        guard HMAC<SHA256>.isValidAuthenticationCode(found.signature, authenticating: base, using: key.secret) else {
            throw MACFailure("MAC does not match")
        }
        return fields
    }

    /// Checks that a commit is the one its MAC describes.
    static func verify(_ commit: Commit, key: MACKey, header: (String) -> String?) throws {
        let fields = try verify(.commit, key: key, header: header)
        func bare(_ k: String) -> SFBareItem? {
            if case .item(let item)? = fields[member: k] { return item.value }
            return nil
        }
        guard bare("ver") == .integer(Int64(commit.ver)), bare("repo") == .string(commit.repo), bare("space") == .string(commit.space),
            bare("rev") == .string(commit.rev), case .bytes(let data)? = bare("data"), Data(anyBase64: commit.data.base64) == data
        else {
            throw MACFailure("commit does not match its MAC")
        }
    }

    /// Checks that a record is the one its MAC names.
    static func verifyRecord(uri: String, cid: String, key: MACKey, header: (String) -> String?) throws {
        let fields = try verify(.record, key: key, header: header)
        guard case .item(let u)? = fields[member: "uri"], u.value == .string(uri), case .item(let c)? = fields[member: "cid"], c.value == .string(cid)
        else {
            throw MACFailure("record does not match its MAC")
        }
    }
}
