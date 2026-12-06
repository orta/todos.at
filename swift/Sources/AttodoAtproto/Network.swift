import Foundation
import os

/// What went wrong signing in or talking to a host.
public enum AtprotoError: Error, CustomStringConvertible, Sendable {
    /// No response: offline, timed out, connection reset.
    case network(String)
    /// A host answered with an XRPC error, or an OAuth server with an OAuth one.
    case xrpc(XRPCError)
    /// Something didn't parse, or didn't check out.
    case invalid(String)
    /// The account's session has ended (refused, revoked or signed out): sign in again.
    case sessionEnded(did: String)
    /// The person closed the sign-in page, or the sign-in was cancelled.
    case cancelled

    public var description: String {
        switch self {
        case .network(let m): "network error: \(m)"
        case .xrpc(let e): e.description
        case .invalid(let m): m
        case .sessionEnded(let did): "the session for \(did) has ended: sign in again"
        case .cancelled: "sign-in was cancelled"
        }
    }
}

/// An error a host answered with: `{ error, message }`, by status.
public struct XRPCError: Error, CustomStringConvertible, Sendable, Hashable {
    public var status: Int
    /// The XRPC error name (`RecordNotFound`), or an OAuth error code (`invalid_grant`).
    public var error: String
    public var message: String
    /// For a 429: how long to wait, from `Retry-After` or `RateLimit-Reset`.
    public var retryAfterMs: Int64?
    /// What answered: an XRPC method (`com.atproto.space.listSpaces`), or the
    /// path of an OAuth endpoint (`/oauth/par`).
    public var method: String? = nil

    public var description: String {
        (method.map { "\($0): " } ?? "") + "\(status) \(error)" + (message.isEmpty || message == error ? "" : ": \(message)")
    }
}

/// How the library reaches the network. The defaults suit an app; tests
/// point it at fakes.
public struct AtprotoNetwork: Sendable {
    /// Makes one HTTP request.
    public typealias Fetch = @Sendable (URLRequest) async throws -> (Data, HTTPURLResponse)

    public var fetch: Fetch
    /// Where `did:plc` documents come from.
    public var plcDirectory: URL
    /// Allow `http:` hosts, for a local PDS in development and tests. Real
    /// hosts are always `https:`.
    public var allowHTTP: Bool

    public init(fetch: @escaping Fetch = AtprotoNetwork.urlSession(.shared), plcDirectory: URL = URL(string: "https://plc.directory")!, allowHTTP: Bool = false) {
        self.fetch = fetch
        self.plcDirectory = plcDirectory
        self.allowHTTP = allowHTTP
    }

    public static let `default` = AtprotoNetwork()

    /// Requests through a URLSession.
    public static func urlSession(_ session: URLSession) -> Fetch {
        { request in
            let (data, response) = try await session.data(for: request)
            guard let http = response as? HTTPURLResponse else { throw AtprotoError.network("not an HTTP response") }
            return (data, http)
        }
    }

    /// Sends a request; anything thrown on the way is a network error.
    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        guard let url = request.url, url.scheme == "https" || (allowHTTP && url.scheme == "http") else {
            throw AtprotoError.invalid("refusing to send a request to \(request.url?.absoluteString ?? "nowhere"): hosts must be https")
        }
        try Task.checkCancellation()
        do {
            let (data, response) = try await fetch(request)
            Self.log(request, response, data)
            return (data, response)
        } catch let e as AtprotoError {
            throw e
        } catch is CancellationError {
            throw CancellationError()
        } catch let e as URLError where e.code == .cancelled && Task.isCancelled {
            throw CancellationError()
        } catch {
            throw AtprotoError.network(String(describing: error))
        }
    }

    /// Every answer goes to the unified log, subsystem `at.todos.AttodoAtproto`:
    /// errors as errors, which are kept, and the rest at debug level, which
    /// only a stream sees (`log stream --level debug --predicate 'subsystem == "at.todos.AttodoAtproto"'`).
    /// Methods, hosts and query strings are logged, never headers or bodies:
    /// tokens travel in those.
    static let logger = Logger(subsystem: "at.todos.AttodoAtproto", category: "network")

    static func log(_ request: URLRequest, _ response: HTTPURLResponse, _ data: Data) {
        guard let url = request.url else { return }
        let what = "\(request.httpMethod ?? "GET") \(url.host() ?? "")\(url.path())" + (url.query().map { "?\($0)" } ?? "")
        if (200..<300).contains(response.statusCode) {
            logger.debug("\(what, privacy: .public) \(response.statusCode)")
        } else {
            let e = XRPCError.from(response, data)
            logger.error("\(what, privacy: .public) \(e.status) \(e.error, privacy: .public): \(e.message, privacy: .public)")
        }
    }

    /// A GET for JSON.
    func getJSON<T: Decodable>(_ type: T.Type, _ url: URL) async throws -> T {
        var request = URLRequest(url: url)
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        let (data, response) = try await send(request)
        guard (200..<300).contains(response.statusCode) else {
            throw AtprotoError.xrpc(XRPCError.from(response, data))
        }
        do {
            return try JSONDecoder().decode(T.self, from: data)
        } catch {
            throw AtprotoError.invalid("\(url.absoluteString) didn't answer with what was expected: \(error)")
        }
    }
}

extension XRPCError {
    /// The error a response carries. A host that sends no name gets one from
    /// its status.
    static func from(_ response: HTTPURLResponse, _ data: Data, now: Date = Date()) -> XRPCError {
        struct Body: Decodable {
            var error: String?
            var message: String?
            var error_description: String?
        }
        let body = try? JSONDecoder().decode(Body.self, from: data)
        let status = response.statusCode
        let name = body?.error ?? HTTPURLResponse.localizedString(forStatusCode: status)
        var e = XRPCError(status: status, error: name, message: body?.message ?? body?.error_description ?? "")
        if status == 429 { e.retryAfterMs = retryAfterMs(response, now: now) }
        e.method = method(of: response.url)
        return e
    }

    static func method(of url: URL?) -> String? {
        guard let path = url?.path(), !path.isEmpty else { return nil }
        return path.hasPrefix("/xrpc/") ? String(path.dropFirst("/xrpc/".count)) : path
    }

    static func retryAfterMs(_ response: HTTPURLResponse, now: Date) -> Int64 {
        if let after = response.value(forHTTPHeaderField: "Retry-After")?.trimmingCharacters(in: .whitespaces) {
            if let seconds = Int64(after), seconds > 0 { return seconds * 1000 }
            let f = DateFormatter()
            f.locale = Locale(identifier: "en_US_POSIX")
            f.timeZone = TimeZone(identifier: "GMT")
            f.dateFormat = "EEE, dd MMM yyyy HH:mm:ss zzz"
            if let date = f.date(from: after), date > now { return Int64(date.timeIntervalSince(now) * 1000) }
        }
        if let reset = response.value(forHTTPHeaderField: "RateLimit-Reset").flatMap({ Double($0) }), reset > now.timeIntervalSince1970 {
            return Int64((reset - now.timeIntervalSince1970) * 1000)
        }
        return 60_000
    }
}

/// XRPC URLs and bodies.
enum XRPC {
    static func url(_ service: URL, _ nsid: String, _ params: [(String, String?)] = []) -> URL {
        var parts = URLComponents(url: service, resolvingAgainstBaseURL: false)!
        parts.path = "/xrpc/" + nsid
        let items = params.compactMap { k, v in v.map { URLQueryItem(name: k, value: $0) } }
        if !items.isEmpty {
            parts.queryItems = items
            // `+` means a space to many servers: escape it, as URLSearchParams would.
            parts.percentEncodedQuery = parts.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        }
        return parts.url!
    }

    static func query(_ url: URL, headers: [String: String] = [:]) -> URLRequest {
        var request = URLRequest(url: url)
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        for (k, v) in headers { request.setValue(v, forHTTPHeaderField: k) }
        return request
    }

    static func procedure(_ url: URL, body: Data, headers: [String: String] = [:]) -> URLRequest {
        var request = query(url, headers: headers)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = body
        return request
    }

    /// The body of a successful answer, decoded; an error answer throws.
    static func decode<T: Decodable>(_ type: T.Type, _ data: Data, _ response: HTTPURLResponse) throws -> T {
        guard (200..<300).contains(response.statusCode) else { throw AtprotoError.xrpc(XRPCError.from(response, data)) }
        do {
            return try JSONDecoder().decode(T.self, from: data)
        } catch {
            throw AtprotoError.invalid("invalid response from \(response.url?.path ?? "a host"): \(error)")
        }
    }
}
