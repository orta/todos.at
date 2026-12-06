import Foundation
import dnssd

/// A DID document, as far as atproto reads one.
public struct DIDDocument: Decodable, Sendable, Hashable {
    public var id: String
    public var alsoKnownAs: [String]?
    public var verificationMethod: [VerificationMethod]?
    public var service: [Service]?

    public struct VerificationMethod: Decodable, Sendable, Hashable {
        public var id: String
        public var type: String
        public var publicKeyMultibase: String?
    }

    public struct Service: Decodable, Sendable, Hashable {
        public var id: String
        public var type: String
        public var serviceEndpoint: ServiceEndpoint?
    }

    /// A service endpoint: atproto's are strings, though DID documents allow more.
    public struct ServiceEndpoint: Decodable, Sendable, Hashable {
        public var url: String?

        public init(from decoder: Decoder) throws {
            url = try? decoder.singleValueContainer().decode(String.self)
        }
    }

    /// Whether an id names this document's `#fragment`, relative or absolute.
    private func names(_ id: String, _ fragment: String) -> Bool {
        id == "#" + fragment || id == self.id + "#" + fragment
    }

    /// The account's PDS: its `#atproto_pds` service.
    public var pds: URL? {
        guard let s = service?.first(where: { names($0.id, "atproto_pds") && $0.type == "AtprotoPersonalDataServer" }),
            let url = s.serviceEndpoint?.url.flatMap(URL.init(string:)), url.scheme == "https" || url.scheme == "http"
        else { return nil }
        return url
    }

    /// The `#atproto_kem` key, which space MACs are keyed against, as a `did:key`.
    public var kemKey: String? {
        guard let m = verificationMethod?.first(where: { names($0.id, "atproto_kem") }), let multibase = m.publicKeyMultibase else { return nil }
        return try? DidKey.fromVerificationMethod(type: m.type, publicKeyMultibase: multibase)
    }

    /// The handle the document claims, unverified.
    public var claimedHandle: String? {
        alsoKnownAs?.first { $0.hasPrefix("at://") }.map { String($0.dropFirst("at://".count)) }
    }
}

/// Resolves DIDs to their documents, and handles to DIDs, with a cache.
public actor IdentityResolver {
    private let network: AtprotoNetwork
    private var documents: [String: (document: DIDDocument, at: Date)] = [:]
    private let ttl: TimeInterval = 3600

    public init(network: AtprotoNetwork = .default) {
        self.network = network
    }

    /// A DID's document, from the cache unless `fresh`.
    public func document(_ did: String, fresh: Bool = false) async throws -> DIDDocument {
        if !fresh, let cached = documents[did], Date().timeIntervalSince(cached.at) < ttl { return cached.document }
        let url: URL
        if did.hasPrefix("did:plc:") {
            url = network.plcDirectory.appendingPathComponent(did)
        } else if did.hasPrefix("did:web:") {
            // atproto's did:webs are hostnames, with no path; a port is for development.
            let host = String(did.dropFirst("did:web:".count)).removingPercentEncoding ?? ""
            let scheme = network.allowHTTP && host.hasPrefix("localhost") ? "http" : "https"
            guard !host.isEmpty, !host.contains("/"), let u = URL(string: "\(scheme)://\(host)/.well-known/did.json") else {
                throw AtprotoError.invalid("unsupported did:web: \(did)")
            }
            url = u
        } else {
            throw AtprotoError.invalid("unsupported DID method: \(did)")
        }
        let document = try await network.getJSON(DIDDocument.self, url)
        guard document.id == did else { throw AtprotoError.invalid("the document for \(did) is for \(document.id)") }
        documents[did] = (document, Date())
        return document
    }

    /// The DID a handle points to: from DNS (`_atproto.<handle>` TXT) or
    /// `https://<handle>/.well-known/atproto-did`, whichever answers first.
    public func did(forHandle handle: String) async throws -> String {
        let handle = handle.lowercased()
        let network = network
        return try await withThrowingTaskGroup(of: String?.self) { group in
            group.addTask { await DNSTXT.atprotoDID(handle) }
            group.addTask {
                guard let url = URL(string: "https://\(handle)/.well-known/atproto-did") else { return nil }
                guard let (data, response) = try? await network.send(URLRequest(url: url)), response.statusCode == 200 else { return nil }
                let did = String(decoding: data.prefix(2048), as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
                return did.hasPrefix("did:") && !did.contains(where: \.isWhitespace) ? did : nil
            }
            for try await did in group {
                if let did {
                    group.cancelAll()
                    return did
                }
            }
            throw AtprotoError.invalid("couldn't find the account for @\(handle)")
        }
    }

    /// A handle or DID's account: its DID, document, and its handle if the
    /// document and the handle agree on each other.
    public func resolve(_ identifier: String) async throws -> (did: String, document: DIDDocument, handle: String?) {
        var input = identifier.trimmingCharacters(in: .whitespacesAndNewlines)
        if input.hasPrefix("@") { input.removeFirst() }
        if input.hasPrefix("at://") { input.removeFirst(5) }
        if input.hasPrefix("did:") {
            let document = try await document(input)
            var handle: String? = nil
            if let claimed = document.claimedHandle, (try? await did(forHandle: claimed)) == input { handle = claimed }
            return (input, document, handle)
        }
        guard Self.isHandle(input) else { throw AtprotoError.invalid("\(identifier) isn't a handle") }
        let did = try await did(forHandle: input)
        let document = try await document(did)
        guard document.claimedHandle?.lowercased() == input.lowercased() else {
            throw AtprotoError.invalid("@\(input) points to \(did), whose document doesn't name it back")
        }
        return (did, document, input.lowercased())
    }

    static func isHandle(_ s: String) -> Bool {
        let labels = s.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2, s.count <= 253 else { return false }
        return labels.allSatisfy { label in
            !label.isEmpty && label.count <= 63 && label.first != "-" && label.last != "-"
                && label.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }
        } && labels.last!.first!.isLetter
    }
}

/// `_atproto.<handle>` TXT records, through the system resolver.
enum DNSTXT {
    static func atprotoDID(_ handle: String) async -> String? {
        let records = await txt("_atproto." + handle)
        let dids = records.compactMap { r in r.hasPrefix("did=") ? String(r.dropFirst(4)) : nil }
        // More than one is a misconfiguration: trust none.
        return dids.count == 1 ? dids[0] : nil
    }

    /// One lookup's state, touched only on its queue.
    private final class Query: @unchecked Sendable {
        var records: [String] = []
        var continuation: CheckedContinuation<[String], Never>?
        var ref: DNSServiceRef?
        var done = false

        func finish() {
            done = true
            if let ref { DNSServiceRefDeallocate(ref) }
            ref = nil
            continuation?.resume(returning: records)
            continuation = nil
        }
    }

    static func txt(_ name: String, timeout: TimeInterval = 5) async -> [String] {
        let queue = DispatchQueue(label: "attodo.dns")
        let query = Query()
        return await withTaskCancellationHandler {
            await txt(name, timeout: timeout, query: query, queue: queue)
        } onCancel: {
            queue.async { query.finish() }
        }
    }

    private static func txt(_ name: String, timeout: TimeInterval, query: Query, queue: DispatchQueue) async -> [String] {
        await withCheckedContinuation { continuation in
            queue.async {
                // Cancelled before it started.
                if query.done { return continuation.resume(returning: []) }
                query.continuation = continuation
                var ref: DNSServiceRef?
                let context = Unmanaged.passUnretained(query).toOpaque()
                // Intermediates, so that a name with no records answers at once
                // rather than at the timeout.
                let callback: DNSServiceQueryRecordReply = { _, flags, _, error, _, type, _, length, rdata, _, context in
                    guard let context else { return }
                    let query = Unmanaged<Query>.fromOpaque(context).takeUnretainedValue()
                    guard error == DNSServiceErrorType(kDNSServiceErr_NoError) else { return query.finish() }
                    guard type == UInt16(kDNSServiceType_TXT) else { return }
                    if let rdata, flags & DNSServiceFlags(kDNSServiceFlagsAdd) != 0 {
                        query.records.append(DNSTXT.strings(Data(bytes: rdata, count: Int(length))))
                    }
                    if flags & DNSServiceFlags(kDNSServiceFlagsMoreComing) == 0 { query.finish() }
                }
                let err = DNSServiceQueryRecord(
                    &ref, DNSServiceFlags(kDNSServiceFlagsReturnIntermediates), 0, name, UInt16(kDNSServiceType_TXT), UInt16(kDNSServiceClass_IN),
                    callback, context)
                guard err == DNSServiceErrorType(kDNSServiceErr_NoError), let ref else {
                    query.finish()
                    return
                }
                query.ref = ref
                DNSServiceSetDispatchQueue(ref, queue)
                queue.asyncAfter(deadline: .now() + timeout) { query.finish() }
            }
        }
    }

    /// A TXT record's character-strings, joined.
    static func strings(_ rdata: Data) -> String {
        var out = Data()
        var i = rdata.startIndex
        while i < rdata.endIndex {
            let n = Int(rdata[i])
            let start = rdata.index(after: i)
            let end = min(rdata.endIndex, start + n)
            out.append(rdata[start..<end])
            i = end
        }
        return String(decoding: out, as: UTF8.self)
    }
}
