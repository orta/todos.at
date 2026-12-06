import CAttodo
import Foundation

/// Why the engine refused a call: `name` is the kind of failure, `code` the
/// reason, as the npm package names them.
///
/// | `name` | `code` |
/// | --- | --- |
/// | `EditFailure` | the engine refused an edit: `ReadOnly`, `Deleted`, `NotFound`, `TooLarge`, `InvalidValue`, `UnknownSpace`… |
/// | `SyncFailure` | a space couldn't be synced at all: `Transport:Network`, `AccessLost:SpaceDeleted`, `Blocked`… |
/// | `InvalidArgument` | an argument didn't read: a date that doesn't exist, a malformed space |
/// | `InvalidState` | `Syncing`: a sync of this device is already running |
/// | `InvalidResponse` | the library answered with something this package can't read: a bug |
/// | `Panic` | a bug in the engine; the device can no longer be used |
public struct AttodoError: Error, Codable, Hashable, Sendable, LocalizedError, CustomStringConvertible {
    public var name: String
    public var code: String
    public var message: String

    public init(name: String, code: String, message: String) {
        self.name = name
        self.code = code
        self.message = message
    }

    public var errorDescription: String? { message }
    public var description: String { "\(name) (\(code)): \(message)" }

    static func invalidResponse(_ message: String) -> AttodoError {
        AttodoError(name: "InvalidResponse", code: "InvalidResponse", message: message)
    }
}

enum JSON {
    static func text<T: Encodable>(_ value: T) throws -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        return String(decoding: try encoder.encode(value), as: UTF8.self)
    }

    static func data<T: Encodable>(_ value: T) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes, .sortedKeys]
        return try encoder.encode(value)
    }

    static func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        try JSONDecoder().decode(type, from: data)
    }
}

/// A call's arguments, by name, as the library reads them.
struct Args: Encodable {
    var fields: [String: any Encodable]

    init(_ fields: [String: any Encodable] = [:]) {
        self.fields = fields
    }

    private struct Key: CodingKey {
        var stringValue: String
        var intValue: Int? { nil }
        init(stringValue: String) { self.stringValue = stringValue }
        init?(intValue: Int) { nil }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Key.self)
        for (k, v) in fields {
            try c.encode(v, forKey: Key(stringValue: k))
        }
    }

    var text: String {
        get throws {
            do {
                return try JSON.text(self)
            } catch {
                throw AttodoError(name: "InvalidArgument", code: "InvalidArgument", message: "\(error)")
            }
        }
    }
}

/// Takes a string the library returned, and frees it.
func take(_ p: UnsafeMutablePointer<CChar>?) -> Data {
    guard let p else { return Data() }
    defer { attodo_string_free(p) }
    return Data(bytes: p, count: strlen(p))
}

private struct Envelope<Value: Decodable>: Decodable {
    var ok: Bool
    var value: Value?
    var error: AttodoError?
}

/// The value of an envelope the library returned (`nil` for none), or its
/// error, thrown.
func value<V: Decodable>(_ p: UnsafeMutablePointer<CChar>?, as type: V.Type) throws -> V? {
    let data = take(p)
    let envelope: Envelope<V>
    do {
        envelope = try JSON.decode(Envelope<V>.self, from: data)
    } catch {
        throw AttodoError.invalidResponse("\(error): \(String(decoding: data, as: UTF8.self))")
    }
    if envelope.ok { return envelope.value }
    throw envelope.error ?? AttodoError.invalidResponse("an error without a description")
}

/// As `value`, for calls that always return something.
func required<V: Decodable>(_ p: UnsafeMutablePointer<CChar>?, as type: V.Type) throws -> V {
    guard let v = try value(p, as: type) else { throw AttodoError.invalidResponse("no value") }
    return v
}

/// As `value`, for calls that return nothing.
func nothing(_ p: UnsafeMutablePointer<CChar>?) throws {
    _ = try value(p, as: JSONValue.self)
}
