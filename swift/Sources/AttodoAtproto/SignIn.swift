import AuthenticationServices
import Foundation
import SwiftUI

#if canImport(AppKit)
    import AppKit
#elseif canImport(UIKit)
    import UIKit
#endif

// Showing the authorization server's page: in a sheet over the app
// (ASWebAuthenticationSession), or in the person's own browser, which comes
// back through the app's URL scheme. A loopback client always uses the
// browser, coming back to a server on 127.0.0.1.

extension AtprotoAuth {
    /// Signs in through a sheet over the app, which closes itself when the
    /// server sends the browser back. On iOS it's Safari; on macOS it's the
    /// default browser if that browser supports it, and Safari if not.
    ///
    /// - Parameters:
    ///   - identifier: a handle, DID, or PDS or entryway URL.
    ///   - anchor: the window to show it over; the key window if `nil`.
    ///   - ephemeral: don't share cookies with the browser, so the person
    ///     signs in from scratch.
    @MainActor
    public func signIn(_ identifier: String, anchor: ASPresentationAnchor? = nil, ephemeral: Bool = false) async throws -> AtprotoSession {
        if client.isLoopback { return try await signInWithBrowser(identifier) }
        let request = try await authorize(identifier)
        let provider = AnchorProvider(anchor: anchor)
        let callback: URL
        do {
            callback = try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<URL, Error>) in
                    let session = ASWebAuthenticationSession(url: request.url, callbackURLScheme: request.callbackScheme) { url, error in
                        if let url {
                            continuation.resume(returning: url)
                        } else if let error = error as? ASWebAuthenticationSessionError, error.code == .canceledLogin {
                            continuation.resume(throwing: AtprotoError.cancelled)
                        } else {
                            continuation.resume(throwing: error ?? AtprotoError.cancelled)
                        }
                    }
                    session.presentationContextProvider = provider
                    session.prefersEphemeralWebBrowserSession = ephemeral
                    provider.session = session
                    if !session.start() { continuation.resume(throwing: AtprotoError.invalid("the sign-in sheet couldn't be shown")) }
                }
            } onCancel: {
                Task { @MainActor in provider.session?.cancel() }
            }
        } catch {
            cancel(request)
            throw error
        }
        return try await complete(callback)
    }

    /// Signs in through SwiftUI's `webAuthenticationSession` environment value.
    @MainActor
    public func signIn(_ identifier: String, using session: WebAuthenticationSession, ephemeral: Bool = false) async throws -> AtprotoSession {
        if client.isLoopback { return try await signInWithBrowser(identifier) }
        let request = try await authorize(identifier)
        let callback: URL
        do {
            callback = try await session.authenticate(
                using: request.url, callbackURLScheme: request.callbackScheme, preferredBrowserSession: ephemeral ? .ephemeral : .shared)
        } catch let error as ASWebAuthenticationSessionError where error.code == .canceledLogin {
            cancel(request)
            throw AtprotoError.cancelled
        } catch {
            cancel(request)
            throw error
        }
        return try await complete(callback)
    }

    /// Signs in through the person's own browser, where they may already be
    /// signed in to their server. It comes back to the app through its URL
    /// scheme, which the app registers and passes to `handleRedirect(_:)`.
    /// Cancel the task to give up waiting.
    ///
    /// - Parameter browser: on macOS, the browser to use (see
    ///   `AtprotoAuth.browsers`); the default browser if `nil`.
    @MainActor
    public func signInWithBrowser(_ identifier: String, browser: URL? = nil) async throws -> AtprotoSession {
        if client.isLoopback {
            let server = try await LoopbackServer.start()
            defer { server.stop() }
            let request = try await authorize(identifier, redirectURI: server.redirectURI)
            do {
                try await Self.open(request.url, in: browser)
                return try await complete(try await server.next())
            } catch {
                cancel(request)
                throw error
            }
        }
        let request = try await authorize(identifier)
        async let redirect = self.redirect(for: request)
        do {
            try await Self.open(request.url, in: browser)
        } catch {
            cancel(request)
            _ = try? await redirect
            throw error
        }
        return try await complete(try await redirect)
    }

    @MainActor
    static func open(_ url: URL, in browser: URL?) async throws {
        #if canImport(AppKit)
            if let browser {
                let configuration = NSWorkspace.OpenConfiguration()
                configuration.activates = true
                _ = try await NSWorkspace.shared.open([url], withApplicationAt: browser, configuration: configuration)
            } else if !NSWorkspace.shared.open(url) {
                throw AtprotoError.invalid("no browser opened \(url.absoluteString)")
            }
        #elseif canImport(UIKit)
            guard await UIApplication.shared.open(url) else { throw AtprotoError.invalid("no browser opened \(url.absoluteString)") }
        #endif
    }

    #if canImport(AppKit)
        /// A browser the Mac has.
        public struct Browser: Sendable, Hashable, Identifiable {
            public var name: String
            /// The app, to pass to `signInWithBrowser(_:browser:)`.
            public var url: URL
            public var id: URL { url }
        }

        /// The Mac's browsers, the default first.
        @MainActor
        public static var browsers: [Browser] {
            let probe = URL(string: "https://example.com")!
            let all = NSWorkspace.shared.urlsForApplications(toOpen: probe)
            let preferred = NSWorkspace.shared.urlForApplication(toOpen: probe)
            let sorted = all.filter { $0 == preferred } + all.filter { $0 != preferred }
            return sorted.map { url in
                let name = (Bundle(url: url)?.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String)
                    ?? FileManager.default.displayName(atPath: url.path).replacingOccurrences(of: ".app", with: "")
                return Browser(name: name, url: url)
            }
        }

        /// The default browser.
        @MainActor
        public static var defaultBrowser: Browser? { browsers.first }
    #endif
}

@MainActor
private final class AnchorProvider: NSObject, ASWebAuthenticationPresentationContextProviding {
    let anchor: ASPresentationAnchor?
    var session: ASWebAuthenticationSession?

    init(anchor: ASPresentationAnchor?) {
        self.anchor = anchor
    }

    nonisolated func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        MainActor.assumeIsolated {
            if let anchor { return anchor }
            #if canImport(AppKit)
                return NSApp.keyWindow ?? NSApp.windows.first { $0.isVisible } ?? ASPresentationAnchor()
            #else
                let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
                return scenes.flatMap(\.windows).first { $0.isKeyWindow } ?? scenes.first.map { UIWindow(windowScene: $0) } ?? ASPresentationAnchor()
            #endif
        }
    }
}
