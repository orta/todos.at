# Releasing

Five packages are released together, at one version:

| Package | Registry | From |
| --- | --- | --- |
| `attodo-sync` | crates.io | `rust/attodo-sync` |
| `attodo-sync` | npm | `js/sync`: the same crate, as WebAssembly, built from `rust/attodo-wasm` |
| `attodo-atproto` | npm | `js/atproto`: the engine's transport over `@atproto/lex-space`, finding the user's spaces, the sync loop, signing in from Node, and the lexicons' generated code. Its peer dependency on `attodo-sync` is pinned to the same version. |
| `@orta/attodo` | npm | `reference/cli`: the terminal app, which depends on `attodo-sync` and `attodo-atproto` at the same version. Its command is `attodo`; npm refuses `attodo` as a package name, as too close to `autod`. |
| `Attodo` | Swift Package Manager, as [`orta/attodo-swift`](https://github.com/orta/attodo-swift) | `swift`: the Swift code, over the C library (`rust/attodo-ffi`) built as an XCFramework and attached to the GitHub release. The package's tag is the release's. |

All five are MIT. A package ships only files from its own directory, so each has a copy of the root `LICENSE`, and so does the C library: change one, change all seven.

Releases are published by `.github/workflows/release.yml` on the GitHub mirror. Tags pushed to tangled reach the mirror, and a `v*` tag starts the workflow. It runs CI and checks that the tag matches every version. Then it publishes the crate, the npm engine, its transport and the CLI, in that order. Alongside them, on macOS, it builds the XCFramework with `swift/build-xcframework.sh --release`, checks it with `swift/check-xcframework.sh` and runs the Swift tests on it, attaches it to a GitHub release for the tag, and pushes the Swift package to `orta/attodo-swift`. Any package already published at that version is skipped, so a release that fails partway can be run again.

The Swift package has a repository of its own because Swift Package Manager reads a package from the root of a repository, and its `Package.swift` has to hold the checksum of a zip that the release builds, which can't be in the commit the tag names. `swift/release-package.sh` writes it from `swift/`, with `.binaryTarget(url:checksum:)` in place of the local XCFramework.

Two more aren't published yet, and are built from a checkout: the C library on its own ([`rust/attodo-ffi`](rust/attodo-ffi)) and the .NET library ([`dotnet/`](dotnet)). They are at the same version as the rest: the C library's comes from `rust/Cargo.toml`, and so does `Attodo.csproj`'s. Publishing the .NET library on NuGet needs the native library built for each runtime (`win-x64`, `win-arm64`, `linux-x64`, `linux-arm64`, `osx-arm64`, `osx-x64`), put under one folder as `<rid>/native/`, and packed with `AttodoRuntimesDir` set to it.

## Each release

```sh
node scripts/versions.mjs 0.2.0     # sets the version everywhere, and updates both lockfiles
git commit -am "Release 0.2.0"
git tag v0.2.0
git push origin main v0.2.0
```

A prerelease version (`0.2.0-rc.1`) goes to npm under the `next` tag rather than `latest`, and its GitHub release is marked as a prerelease. `node scripts/versions.mjs` with no argument prints the versions, and fails if they differ.

## The lexicons

Servers fetch the space types before they grant their OAuth scopes, and check writes against their collections ([SPEC §3.1](SPEC.md#31-space-types)). Until they can, signing in to any attodo app fails with `invalid_scope`: "Unable to retrieve space declarations". So `lexicons/` is published too, as `com.atproto.lexicon.schema` records in orta.io's repo (`did:plc:t732otzqvkch7zz5d37537ry`). The DNS TXT record `_lexicon.todos.at`, `did=did:plc:t732otzqvkch7zz5d37537ry`, tells servers where they are.

The lexicons aren't versioned with the packages: they go out when they change. `.github/workflows/lexicons.yml` runs on the GitHub mirror when a push to `main` changes `lexicons/`. Once CI passes, it publishes them with `scripts/lexicons.mjs`, which writes the lexicons that are new or changed, in one commit, then checks them the way a server reads them. It never deletes a record: a lexicon removed from `lexicons/` stays published, and `check` lists it. The run fails if `_lexicon.todos.at` doesn't name orta.io, since servers wouldn't find them.

So a change to the lexicons is live once its push to `main` has gone through. Merge it before the apps that need it ship. To run the workflow without a change, such as after replacing the app password, use "Run workflow" on its page. The script runs from a checkout too:

```sh
node scripts/lexicons.mjs check                       # what servers find, through the DNS record
node scripts/lexicons.mjs publish orta.io --dry-run   # what it would write
node scripts/lexicons.mjs publish orta.io             # asks for an app password, or reads ATPROTO_APP_PASSWORD
```

## How publishing is set up

Both registries trust `release.yml` through trusted publishing (OIDC, environment `release`), so no token is stored for them. Versions the workflow publishes to npm carry provenance, which links each one to the commit and run that built it. To stop a tag alone from publishing, require a reviewer for the `release` environment on GitHub.

npm sets up trusted publishing on a package's settings page, so a new package's first version is published by hand ([below](#by-hand)). Then, on npmjs.com, add the GitHub mirror's `release.yml`, with the environment `release`, as the package's trusted publisher. Until every npm package trusts the workflow, a release stops before it publishes anything, at the step that checks.

The Swift package needs the one stored secret: a workflow's own token can write only to its own repository, so the workflow pushes to `orta/attodo-swift` with a deploy key. To set it up:

1. Create `orta/attodo-swift` on GitHub. It can be empty: the workflow writes all of it.
2. Make a key: `ssh-keygen -t ed25519 -N "" -C "todos.at release" -f attodo-swift-deploy`.
3. In `orta/attodo-swift`, under Settings › Deploy keys, add `attodo-swift-deploy.pub` and allow write access.
4. In the mirror, under Settings › Environments › `release`, add `attodo-swift-deploy` (the private key) as the secret `SWIFT_DEPLOY_KEY`. Then delete both files.

The XCFramework is attached to the release with the workflow's own token, which has `contents: write` in that job only.

The lexicons need an app password for orta.io, because atproto has no trusted publishing. An app password can write anything in the account's repo, so make one just for this, and you can revoke it without touching anything else:

1. In Bluesky, under Settings › Privacy and Security › App Passwords, add one named "todos.at lexicons".
2. Copy it, then store it in the mirror's `release` environment as the secret `LEXICONS_APP_PASSWORD`: `pbpaste | gh secret set LEXICONS_APP_PASSWORD --env release --repo orta/todos.at`.

## By hand

If the workflow can't publish, you can. You need Rust, [wasm-pack](https://crates.io/crates/wasm-pack), Node 22 or later and Yarn 4.

```sh
cargo login && (cd rust && cargo publish -p attodo-sync)
npm login
yarn install && yarn build
npm publish -w attodo-sync --access public
npm publish -w attodo-atproto --access public
npm publish -w @orta/attodo --access public
```

The Swift package needs a Mac with Xcode, every Apple target (`swift/README.md`), the [GitHub CLI](https://cli.github.com) and push access to `orta/attodo-swift`:

```sh
swift/build-xcframework.sh --release && swift/check-xcframework.sh
(cd swift && ditto -c -k --keepParent Attodo.xcframework ../Attodo.xcframework.zip)
gh release create v0.2.0 Attodo.xcframework.zip --repo orta/todos.at --verify-tag --title v0.2.0
git clone git@github.com:orta/attodo-swift.git ../attodo-swift
git -C ../attodo-swift rm -rq --ignore-unmatch .
swift/release-package.sh v0.2.0 "$(shasum -a 256 Attodo.xcframework.zip | cut -d' ' -f1)" ../attodo-swift
cd ../attodo-swift && git add -A && git commit -m "Attodo 0.2.0" && git tag v0.2.0 && git push origin HEAD:main v0.2.0
```
