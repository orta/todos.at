import Foundation
import Network

/// The 127.0.0.1 server a loopback client's sign-in comes back to: it waits
/// for one `GET /callback`, answers it with a page saying the browser can
/// be closed, and stops.
final class LoopbackServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "attodo.loopback")
    private var callback: CheckedContinuation<URL, Error>?
    private var arrived: Result<URL, Error>?
    private var ready: CheckedContinuation<Void, Error>?
    private(set) var port: UInt16 = 0

    private init(listener: NWListener) {
        self.listener = listener
    }

    var redirectURI: String { "http://127.0.0.1:\(port)/callback" }

    static func start() async throws -> LoopbackServer {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        parameters.allowLocalEndpointReuse = true
        let server = LoopbackServer(listener: try NWListener(using: parameters))
        try await server.listen()
        return server
    }

    private func listen() async throws {
        try await withCheckedThrowingContinuation { (ready: CheckedContinuation<Void, Error>) in
            queue.async { [self] in
                self.ready = ready
                listener.stateUpdateHandler = { [weak self] state in self?.changed(state) }
                listener.newConnectionHandler = { [weak self] connection in self?.accept(connection) }
                listener.start(queue: queue)
            }
        }
    }

    private func changed(_ state: NWListener.State) {
        switch state {
        case .ready:
            port = listener.port?.rawValue ?? 0
            ready?.resume()
            ready = nil
        case .failed(let error):
            ready?.resume(throwing: AtprotoError.network("couldn't listen on 127.0.0.1: \(error)"))
            ready = nil
            finish(.failure(AtprotoError.network("the sign-in server stopped: \(error)")))
        default:
            break
        }
    }

    /// The URL the browser came back to.
    func next() async throws -> URL {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                queue.async {
                    if let arrived = self.arrived {
                        continuation.resume(with: arrived)
                    } else {
                        self.callback = continuation
                    }
                }
            }
        } onCancel: {
            self.queue.async { self.finish(.failure(AtprotoError.cancelled)) }
        }
    }

    func stop() {
        queue.async { self.finish(.failure(AtprotoError.cancelled)) }
    }

    private func finish(_ result: Result<URL, Error>) {
        guard arrived == nil else { return }
        arrived = result
        listener.cancel()
        callback?.resume(with: result)
        callback = nil
    }

    private func accept(_ connection: NWConnection) {
        connection.start(queue: queue)
        connection.receive(minimumIncompleteLength: 1, maximumLength: 16 * 1024) { [weak self] data, _, _, _ in
            guard let self else { return connection.cancel() }
            let head = String(decoding: data ?? Data(), as: UTF8.self)
            let target = head.split(separator: "\r\n").first?.split(separator: " ").dropFirst().first.map(String.init) ?? ""
            guard target.hasPrefix("/callback"), let url = URL(string: "http://127.0.0.1:\(port)\(target)"), url.redirectParameters["state"] != nil else {
                return respond(connection, status: "404 Not Found", body: "Not found.")
            }
            let failed = url.redirectParameters["error"] != nil
            respond(
                connection, status: "200 OK",
                body: failed ? "Signing in didn't work. You can close this window and try again." : "You're signed in. You can close this window.")
            finish(.success(url))
        }
    }

    private func respond(_ connection: NWConnection, status: String, body: String) {
        let html = "<!doctype html><meta charset=utf-8><title>Sign in</title><p style=\"font:16px -apple-system,sans-serif;margin:3em\">\(body)</p>"
        let response = "HTTP/1.1 \(status)\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: \(html.utf8.count)\r\nConnection: close\r\n\r\n\(html)"
        connection.send(content: Data(response.utf8), completion: .contentProcessed { _ in connection.cancel() })
    }
}
