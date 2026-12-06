import Foundation

// Structured field values for HTTP (RFC 8941, RFC 9651): what HTTP message
// signatures and space MACs are written in. Dictionaries and parameters keep
// their order, as serializing them again has to give the same text.

enum SFBareItem: Equatable {
    case integer(Int64)
    case decimal(Double)
    case string(String)
    case token(String)
    case bytes(Data)
    case boolean(Bool)
}

typealias SFParameters = [(key: String, value: SFBareItem)]

struct SFItem {
    var value: SFBareItem
    var params: SFParameters = []
}

struct SFInnerList {
    var items: [SFItem]
    var params: SFParameters = []
}

enum SFMember {
    case item(SFItem)
    case innerList(SFInnerList)
}

typealias SFDictionary = [(key: String, value: SFMember)]

extension Array where Element == (key: String, value: SFBareItem) {
    subscript(param key: String) -> SFBareItem? {
        last { $0.key == key }?.value
    }
}

extension Array where Element == (key: String, value: SFMember) {
    subscript(member key: String) -> SFMember? {
        last { $0.key == key }?.value
    }
}

struct SFError: Error {
    let message: String
}

// MARK: - Serializing

enum SF {
    static func serialize(_ dictionary: SFDictionary) -> String {
        dictionary.map { key, member in
            switch member {
            case .item(let item) where item.value == .boolean(true):
                key + serialize(item.params)
            case .item(let item):
                key + "=" + serialize(item)
            case .innerList(let list):
                key + "=" + serialize(list)
            }
        }.joined(separator: ", ")
    }

    static func serialize(_ list: SFInnerList) -> String {
        "(" + list.items.map(serialize).joined(separator: " ") + ")" + serialize(list.params)
    }

    static func serialize(_ item: SFItem) -> String {
        serialize(item.value) + serialize(item.params)
    }

    static func serialize(_ params: SFParameters) -> String {
        params.map { key, value in
            value == .boolean(true) ? ";" + key : ";" + key + "=" + serialize(value)
        }.joined()
    }

    static func serialize(_ value: SFBareItem) -> String {
        switch value {
        case .integer(let i): return String(i)
        case .decimal(let d):
            var s = String(format: "%.3f", d)
            while s.hasSuffix("0") && !s.hasSuffix(".0") { s.removeLast() }
            return s
        case .string(let s):
            return "\"" + s.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"") + "\""
        case .token(let t): return t
        case .bytes(let b): return ":" + b.base64EncodedString() + ":"
        case .boolean(let b): return b ? "?1" : "?0"
        }
    }

    // MARK: - Parsing

    static func parseDictionary(_ text: String) throws -> SFDictionary {
        var p = Parser(text)
        p.skipSP()
        var out: SFDictionary = []
        while !p.atEnd {
            let key = try p.key()
            let member: SFMember
            if p.peek == UInt8(ascii: "=") {
                p.advance()
                member = try p.member()
            } else {
                member = .item(SFItem(value: .boolean(true), params: try p.parameters()))
            }
            if let i = out.firstIndex(where: { $0.key == key }) {
                out[i].value = member
            } else {
                out.append((key, member))
            }
            p.skipOWS()
            if p.atEnd { break }
            guard p.peek == UInt8(ascii: ",") else { throw SFError(message: "expected a comma") }
            p.advance()
            p.skipOWS()
            if p.atEnd { throw SFError(message: "trailing comma") }
        }
        return out
    }

    private struct Parser {
        let bytes: [UInt8]
        var i = 0

        init(_ text: String) {
            bytes = Array(text.utf8)
        }

        var atEnd: Bool { i >= bytes.count }
        var peek: UInt8? { atEnd ? nil : bytes[i] }
        mutating func advance() { i += 1 }

        mutating func skipSP() {
            while peek == UInt8(ascii: " ") { advance() }
        }

        mutating func skipOWS() {
            while peek == UInt8(ascii: " ") || peek == UInt8(ascii: "\t") { advance() }
        }

        mutating func member() throws -> SFMember {
            if peek == UInt8(ascii: "(") { return .innerList(try innerList()) }
            return .item(try item())
        }

        mutating func innerList() throws -> SFInnerList {
            guard peek == UInt8(ascii: "(") else { throw SFError(message: "expected (") }
            advance()
            var items: [SFItem] = []
            while !atEnd {
                skipSP()
                if peek == UInt8(ascii: ")") {
                    advance()
                    return SFInnerList(items: items, params: try parameters())
                }
                items.append(try item())
                guard peek == UInt8(ascii: " ") || peek == UInt8(ascii: ")") else { throw SFError(message: "malformed inner list") }
            }
            throw SFError(message: "unterminated inner list")
        }

        mutating func item() throws -> SFItem {
            SFItem(value: try bareItem(), params: try parameters())
        }

        mutating func parameters() throws -> SFParameters {
            var out: SFParameters = []
            while peek == UInt8(ascii: ";") {
                advance()
                skipSP()
                let key = try key()
                var value = SFBareItem.boolean(true)
                if peek == UInt8(ascii: "=") {
                    advance()
                    value = try bareItem()
                }
                if let i = out.firstIndex(where: { $0.key == key }) {
                    out[i].value = value
                } else {
                    out.append((key, value))
                }
            }
            return out
        }

        mutating func key() throws -> String {
            guard let c = peek, isLCAlpha(c) || c == UInt8(ascii: "*") else { throw SFError(message: "malformed key") }
            let start = i
            while let c = peek, isLCAlpha(c) || isDigit(c) || "_-.*".utf8.contains(c) { advance() }
            return String(decoding: bytes[start..<i], as: UTF8.self)
        }

        mutating func bareItem() throws -> SFBareItem {
            guard let c = peek else { throw SFError(message: "expected an item") }
            if c == UInt8(ascii: "-") || isDigit(c) { return try number() }
            if c == UInt8(ascii: "\"") { return try string() }
            if c == UInt8(ascii: ":") { return try byteSequence() }
            if c == UInt8(ascii: "?") { return try boolean() }
            if isAlpha(c) || c == UInt8(ascii: "*") { return token() }
            throw SFError(message: "unknown item type")
        }

        mutating func number() throws -> SFBareItem {
            let start = i
            if peek == UInt8(ascii: "-") { advance() }
            var decimal = false
            while let c = peek {
                if isDigit(c) {
                    advance()
                } else if c == UInt8(ascii: "."), !decimal {
                    decimal = true
                    advance()
                } else {
                    break
                }
            }
            let text = String(decoding: bytes[start..<i], as: UTF8.self)
            if decimal {
                guard let d = Double(text), !text.hasSuffix(".") else { throw SFError(message: "malformed decimal") }
                return .decimal(d)
            }
            guard text.count <= 16, let n = Int64(text) else { throw SFError(message: "malformed integer") }
            return .integer(n)
        }

        mutating func string() throws -> SFBareItem {
            advance()
            var out: [UInt8] = []
            while let c = peek {
                advance()
                if c == UInt8(ascii: "\\") {
                    guard let next = peek, next == UInt8(ascii: "\\") || next == UInt8(ascii: "\"") else {
                        throw SFError(message: "bad escape in string")
                    }
                    out.append(next)
                    advance()
                } else if c == UInt8(ascii: "\"") {
                    return .string(String(decoding: out, as: UTF8.self))
                } else if c < 0x20 || c > 0x7e {
                    throw SFError(message: "invalid character in string")
                } else {
                    out.append(c)
                }
            }
            throw SFError(message: "unterminated string")
        }

        mutating func byteSequence() throws -> SFBareItem {
            advance()
            let start = i
            while let c = peek, c != UInt8(ascii: ":") { advance() }
            guard peek == UInt8(ascii: ":") else { throw SFError(message: "unterminated byte sequence") }
            let text = String(decoding: bytes[start..<i], as: UTF8.self)
            advance()
            guard let data = Data(base64Encoded: text) ?? Data(anyBase64: text) else { throw SFError(message: "malformed byte sequence") }
            return .bytes(data)
        }

        mutating func boolean() throws -> SFBareItem {
            advance()
            switch peek {
            case UInt8(ascii: "1"): advance(); return .boolean(true)
            case UInt8(ascii: "0"): advance(); return .boolean(false)
            default: throw SFError(message: "malformed boolean")
            }
        }

        mutating func token() -> SFBareItem {
            let start = i
            while let c = peek, isTChar(c) || c == UInt8(ascii: ":") || c == UInt8(ascii: "/") { advance() }
            return .token(String(decoding: bytes[start..<i], as: UTF8.self))
        }

        private func isDigit(_ c: UInt8) -> Bool { c >= 0x30 && c <= 0x39 }
        private func isLCAlpha(_ c: UInt8) -> Bool { c >= 0x61 && c <= 0x7a }
        private func isAlpha(_ c: UInt8) -> Bool { isLCAlpha(c) || (c >= 0x41 && c <= 0x5a) }
        private func isTChar(_ c: UInt8) -> Bool { isAlpha(c) || isDigit(c) || "!#$%&'*+-.^_`|~".utf8.contains(c) }
    }
}
