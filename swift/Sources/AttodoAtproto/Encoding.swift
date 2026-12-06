import CryptoKit
import Foundation

// Byte encodings: base64 in its forms, base58btc for did:key, and the form
// encoding OAuth bodies use.

extension Data {
    /// Base64url without padding, as JWTs and PKCE use it.
    var base64URL: String {
        base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    /// Base64 in any of its forms: standard or url-safe, padded or not, as
    /// atproto's `$bytes` (unpadded) and structured fields (padded) differ.
    init?(anyBase64 text: String) {
        var s = text.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        s = s.replacingOccurrences(of: "=", with: "")
        let remainder = s.count % 4
        if remainder == 1 { return nil }
        if remainder > 0 { s += String(repeating: "=", count: 4 - remainder) }
        self.init(base64Encoded: s)
    }

    /// Cryptographically random bytes.
    static func random(_ count: Int) -> Data {
        var g = SystemRandomNumberGenerator()
        return Data((0..<count).map { _ in UInt8.random(in: .min ... .max, using: &g) })
    }

    var sha256: Data { Data(SHA256.hash(data: self)) }
}

enum Base58 {
    private static let alphabet = Array("123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".utf8)
    private static let index: [UInt8: Int] = Dictionary(uniqueKeysWithValues: alphabet.enumerated().map { ($1, $0) })

    static func encode(_ data: Data) -> String {
        let bytes = [UInt8](data)
        let zeros = bytes.prefix { $0 == 0 }.count
        var digits: [Int] = []  // base 58, least significant first
        for byte in bytes {
            var carry = Int(byte)
            for i in digits.indices {
                carry += digits[i] << 8
                digits[i] = carry % 58
                carry /= 58
            }
            while carry > 0 {
                digits.append(carry % 58)
                carry /= 58
            }
        }
        let chars = [UInt8](repeating: alphabet[0], count: zeros) + digits.reversed().map { alphabet[$0] }
        return String(decoding: chars, as: UTF8.self)
    }

    static func decode(_ text: String) -> Data? {
        let chars = Array(text.utf8)
        let zeros = chars.prefix { $0 == alphabet[0] }.count
        var bytes: [Int] = []  // base 256, least significant first
        for char in chars {
            guard var carry = index[char] else { return nil }
            for i in bytes.indices {
                carry += bytes[i] * 58
                bytes[i] = carry & 0xff
                carry >>= 8
            }
            while carry > 0 {
                bytes.append(carry & 0xff)
                carry >>= 8
            }
        }
        return Data(repeating: 0, count: zeros) + Data(bytes.reversed().map(UInt8.init))
    }
}

enum FormEncoding {
    /// `application/x-www-form-urlencoded`, as URLSearchParams writes it:
    /// alphanumerics and `*-._` as they are, spaces as `+`, the rest escaped.
    static func encode(_ pairs: [(String, String)]) -> String {
        pairs.map { "\(escape($0.0))=\(escape($0.1))" }.joined(separator: "&")
    }

    static func escape(_ s: String) -> String {
        var out = ""
        for byte in s.utf8 {
            switch byte {
            case UInt8(ascii: "a")...UInt8(ascii: "z"), UInt8(ascii: "A")...UInt8(ascii: "Z"), UInt8(ascii: "0")...UInt8(ascii: "9"),
                UInt8(ascii: "*"), UInt8(ascii: "-"), UInt8(ascii: "."), UInt8(ascii: "_"):
                out.append(Character(UnicodeScalar(byte)))
            case UInt8(ascii: " "):
                out.append("+")
            default:
                out += String(format: "%%%02X", byte)
            }
        }
        return out
    }
}

extension URL {
    /// The query (or, failing that, fragment) parameters of a redirect.
    var redirectParameters: [String: String] {
        guard let parts = URLComponents(url: self, resolvingAgainstBaseURL: false) else { return [:] }
        var items = parts.percentEncodedQueryItems ?? []
        if items.isEmpty, let fragment = parts.percentEncodedFragment {
            var f = URLComponents()
            f.percentEncodedQuery = fragment
            items = f.percentEncodedQueryItems ?? []
        }
        // Form encoding: a `+` is a space, and `%2B` a plus.
        func decode(_ s: String) -> String {
            let spaced = s.replacingOccurrences(of: "+", with: " ")
            return spaced.removingPercentEncoding ?? spaced
        }
        var out: [String: String] = [:]
        for item in items {
            let name = decode(item.name)
            if out[name] == nil { out[name] = decode(item.value ?? "") }
        }
        return out
    }

    /// `scheme://host[:port]`, as DPoP nonces are kept by.
    var origin: String {
        guard let parts = URLComponents(url: self, resolvingAgainstBaseURL: false), let scheme = parts.scheme, let host = parts.host else {
            return absoluteString
        }
        return parts.port.map { "\(scheme)://\(host):\($0)" } ?? "\(scheme)://\(host)"
    }
}

/// A value behind a lock, for the few places state is shared outside an actor.
final class Locked<Value>: @unchecked Sendable {
    private var value: Value
    private let lock = NSLock()

    init(_ value: Value) {
        self.value = value
    }

    func withLock<R>(_ body: (inout Value) throws -> R) rethrows -> R {
        lock.lock()
        defer { lock.unlock() }
        return try body(&value)
    }
}
