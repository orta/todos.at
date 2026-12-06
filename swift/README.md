# Attodo for Swift

The attodo sync engine for Swift apps on macOS and iOS. It's the same Rust engine the crate and the npm package are, built as a C library ([`rust/attodo-ffi`](../rust/attodo-ffi)) and wrapped in Swift. So a Swift app agrees with every other attodo app on what "done" or "today" means and on what each list holds.

It has two libraries:

- `Attodo`, the engine. It merges, syncs, verifies and builds the lists, and sends its requests through a `Transport`.
- `AttodoAtproto`, the engine on atproto: OAuth sign-in (in a sheet, or in the person's own browser), the `Transport` that syncs over atproto spaces with space credentials and checked MACs, and finding the user's spaces. An app shows the sign-in and the lists, and this does the rest.

## Add it

```swift
.package(url: "https://github.com/orta/attodo-swift", from: "0.2.0")
```

Or in Xcode: File › Add Package Dependencies…, with `https://github.com/orta/attodo-swift`. You don't need Rust: the engine comes already built, as an XCFramework attached to each [todos.at release](https://github.com/orta/todos.at/releases). It's a static library, so there's nothing to embed or sign, and it adds about 1 MB to an app for each architecture.

Add the `Attodo` and `AttodoAtproto` products to your app's target. They need macOS 14 or iOS 17.

Each todos.at release makes `attodo-swift` from [`swift/`](../swift) in todos.at, at the same version. Changes and issues go to todos.at.

## Work on it

From a checkout of todos.at, build the XCFramework in `swift/` (needs Rust and Xcode):

```sh
./build-xcframework.sh
```

That quickly makes `Attodo.xcframework`, with a slice for each platform whose Rust targets are installed. `./build-xcframework.sh --release` builds what a release ships, and what CI tests: every slice, optimised at link time, without debug info, and exporting only the C API, so it can share an app with other Rust libraries. Each slice is then about a tenth of the size. `./check-xcframework.sh` checks a `--release` build as an app will meet it. For iOS, install the targets first (from `rust/`, so the pinned toolchain gets them):

```sh
(cd ../rust && rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios)
```

To try a change in an app, add `swift/` as a local package (in Xcode: File › Add Package Dependencies › Add Local…), or from another package:

```swift
.package(path: "../todos.at/swift")
```

`swift test` runs the package's tests: the engine's on its simulated network, and `AttodoAtproto`'s against `@atproto/space`'s own key shares, MACs and signatures (in `Tests/AttodoAtprotoTests/Vectors`, made by `node Tests/make-vectors.mjs`) and against a fake OAuth server. `./interop.sh` runs them with the interop tests too, which sync over the transport against the JS tests' fake atproto host, served by `Tests/fake-host.mjs`. It needs Node and `yarn install` at the root.

## Use it

```swift
import Attodo

let me = "did:plc:alice"
let personal = "at:space/\(me)/at.todos.personalSpace/self"
let today = localDate()  // the user's local date, YYYY-MM-DD

// Once per install; keep it with toJSON() and Device(saved:).
let device = try Device(me: me)
try device.addSpace(personal, kind: .personal)

let milk = try device.addTodo("Buy milk", in: personal, when: .today, today: today)
try device.toggleDone(milk)

// Your Transport, or the in-memory network for demos and tests.
let net = SimNetwork()
try net.createSpace(personal)
let report = try await device.sync(personal, over: net.client(me))

for row in try device.rows(device.lists(today: today).logbook, today: today) {
    print("✔", row.title)
}
let saved = try device.toJSON()
```

`Device` is safe to use from any task: the library locks each device, and a sync doesn't hold the lock while it waits on the network, so edits made during a sync apply at once and are kept. Cancelling the task that runs `sync` ends it at its next request.

On atproto, sign in and sync over the session's transport:

```swift
import AttodoAtproto

let client = OAuthClient.hosted(metadataURL: "https://example.com/oauth-client-metadata.json", redirectURI: "com.example:/oauth")
let auth = AtprotoAuth(client: client, store: KeychainSessionStore(service: "com.example.todos"))
// The session from last time, or a sign-in in a sheet over the app.
let restored = auth.restore()
let session = if let restored { restored } else { try await auth.signIn("alice.bsky.social") }
let personal = try await session.personalSpace()
let report = try await device.sync(personal, over: session.transport)
```

The guide in [`docs/swift.md`](../docs/swift.md) covers signing in, the transport, finding the user's spaces, saving the device and when to sync.
