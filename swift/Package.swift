// swift-tools-version: 6.0
// The attodo sync engine for Swift: rust/attodo-ffi, wrapped. This is the
// package to work on: run ./build-xcframework.sh first, which builds the
// Attodo.xcframework it links. Apps use github.com/orta/attodo-swift, which
// each release makes from this file with release-package.sh.
import PackageDescription

let package = Package(
    name: "Attodo",
    platforms: [.macOS(.v13), .iOS(.v16)],
    products: [
        .library(name: "Attodo", targets: ["Attodo"]),
    ],
    targets: [
        .binaryTarget(name: "CAttodo", path: "Attodo.xcframework"),
        .target(name: "Attodo", dependencies: ["CAttodo"]),
        .testTarget(name: "AttodoTests", dependencies: ["Attodo"]),
    ]
)
