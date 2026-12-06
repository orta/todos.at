// swift-tools-version: 6.0
// The attodo sync engine for Swift: rust/attodo-ffi, wrapped (Attodo), and
// the transport and sign-in that sync it over atproto (AttodoAtproto). This
// is the package to work on: run ./build-xcframework.sh first, which builds
// the Attodo.xcframework it links. Apps use github.com/orta/attodo-swift,
// which each release makes from this file with release-package.sh.
import PackageDescription

let package = Package(
    name: "Attodo",
    platforms: [.macOS(.v14), .iOS(.v17)],
    products: [
        .library(name: "Attodo", targets: ["Attodo"]),
        .library(name: "AttodoAtproto", targets: ["AttodoAtproto"]),
    ],
    targets: [
        .binaryTarget(name: "CAttodo", path: "Attodo.xcframework"),
        .target(name: "Attodo", dependencies: ["CAttodo"]),
        .target(name: "AttodoAtproto", dependencies: ["Attodo"]),
        .testTarget(name: "AttodoTests", dependencies: ["Attodo"]),
        .testTarget(name: "AttodoAtprotoTests", dependencies: ["AttodoAtproto"], resources: [.copy("Vectors")]),
    ]
)
