# Releasing

Three packages are released together, at one version:

| Package | Registry | From |
| --- | --- | --- |
| `attodo-sync` | crates.io | `rust/attodo-sync` |
| `attodo-sync` | npm | `rust/attodo-wasm/npm`: the same crate, as WebAssembly |
| `@orta/attodo` | npm | `node`: the terminal app, which depends on `attodo-sync` at the same version. Its command is `attodo`; npm refuses `attodo` as a package name, as too close to `autod`. |

All three are MIT. A package ships only files from its own directory, so each has a copy of the root `LICENSE`: change one, change all four.

Releases are published by `.github/workflows/release.yml` on the GitHub mirror. Tags pushed to tangled reach the mirror, and a `v*` tag starts the workflow. It runs CI and checks that the tag matches every version. Then it publishes the crate, the npm engine, and the CLI, in that order. Any package already published at that version is skipped, so a release that fails partway can be run again.

## Each release

```sh
node scripts/versions.mjs 0.2.0     # sets the version everywhere, and updates both lockfiles
git commit -am "Release 0.2.0"
git tag v0.2.0
git push origin main v0.2.0
```

A prerelease version (`0.2.0-rc.1`) goes to npm under the `next` tag rather than `latest`. `node scripts/versions.mjs` with no argument prints the versions, and fails if they differ.

## How publishing is set up

Both registries trust `release.yml` through trusted publishing (OIDC, environment `release`), so no token is stored anywhere. Versions the workflow publishes to npm carry provenance, which links each one to the commit and run that built it. To stop a tag alone from publishing, require a reviewer for the `release` environment on GitHub.

## By hand

If the workflow can't publish, you can. You need Rust, [wasm-pack](https://crates.io/crates/wasm-pack), Node 22 or later and Yarn 4.

```sh
cargo login && (cd rust && cargo publish -p attodo-sync)
yarn npm login --publish
yarn install && yarn build
yarn workspace attodo-sync npm publish --access public
yarn workspace @orta/attodo npm publish --access public
```
