import CryptoKit
import Foundation

/// P-256 keys as `did:key`s: `did:key:z` and base58btc of the multicodec
/// prefix `0x80 0x24` and the compressed point.
enum DidKey {
    private static let p256Prefix = Data([0x80, 0x24])
    private static let k256Prefix = Data([0xe7, 0x01])

    static func format(compressed key: Data) -> String {
        "did:key:z" + Base58.encode(p256Prefix + key)
    }

    static func format(_ key: P256.Signing.PublicKey) -> String {
        format(compressed: key.compressedRepresentation)
    }

    static func format(_ key: P256.KeyAgreement.PublicKey) -> String {
        format(compressed: key.compressedRepresentation)
    }

    /// The P-256 key a `did:key` names.
    static func p256(_ didKey: String) throws -> P256.KeyAgreement.PublicKey {
        guard didKey.hasPrefix("did:key:") else { throw AtprotoError.invalid("not a did:key: \(didKey)") }
        let bytes = try multibase(String(didKey.dropFirst("did:key:".count)))
        guard bytes.starts(with: p256Prefix) else { throw AtprotoError.invalid("not a P-256 did:key: \(didKey)") }
        return try key(bytes.dropFirst(2))
    }

    /// The `did:key` of a DID document's verification method: a `Multikey`'s
    /// `publicKeyMultibase` carries the multicodec prefix, and the legacy
    /// `EcdsaSecp256r1VerificationKey2019` holds the bare key.
    static func fromVerificationMethod(type: String, publicKeyMultibase: String) throws -> String {
        let bytes = try multibase(publicKeyMultibase)
        switch type {
        case "Multikey":
            guard bytes.starts(with: p256Prefix) else {
                throw AtprotoError.invalid(bytes.starts(with: k256Prefix) ? "a secp256k1 key where P-256 is needed" : "an unknown key type")
            }
            return format(compressed: try key(bytes.dropFirst(2)).compressedRepresentation)
        case "EcdsaSecp256r1VerificationKey2019":
            return format(compressed: try key(bytes).compressedRepresentation)
        default:
            throw AtprotoError.invalid("unsupported verification method type \(type)")
        }
    }

    private static func key(_ bytes: Data) throws -> P256.KeyAgreement.PublicKey {
        let bytes = Data(bytes)
        do {
            switch bytes.count {
            case 33: return try P256.KeyAgreement.PublicKey(compressedRepresentation: bytes)
            case 65: return try P256.KeyAgreement.PublicKey(x963Representation: bytes)
            default: throw AtprotoError.invalid("a P-256 key of \(bytes.count) bytes")
            }
        } catch let e as AtprotoError {
            throw e
        } catch {
            throw AtprotoError.invalid("not a P-256 point")
        }
    }

    private static func multibase(_ text: String) throws -> Data {
        guard text.first == "z", let bytes = Base58.decode(String(text.dropFirst())) else {
            throw AtprotoError.invalid("not base58btc multibase: \(text)")
        }
        return bytes
    }
}
