// The crate and the npm packages are released together, at one version.
//
//   node scripts/versions.mjs            prints it, and fails if they differ
//   node scripts/versions.mjs 0.2.0      sets it everywhere
//   node scripts/versions.mjs --check v0.2.0   fails unless all are 0.2.0
import { execFileSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'

const root = new URL('..', import.meta.url)
const cargoToml = new URL('rust/Cargo.toml', root)
const npm = {
  'attodo-sync': new URL('rust/attodo-wasm/npm/package.json', root),
  'attodo-atproto': new URL('atproto/package.json', root),
  '@orta/attodo': new URL('node/package.json', root),
}
const SEMVER = /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/

// The `version` line of `[workspace.package]`.
const WORKSPACE_VERSION = /(\[workspace\.package\][^[]*?\nversion = ")([^"]+)(")/

function current() {
  const crate = WORKSPACE_VERSION.exec(readFileSync(cargoToml, 'utf8'))?.[2]
  const [sync, atproto, cli] = ['attodo-sync', 'attodo-atproto', '@orta/attodo'].map((name) => JSON.parse(readFileSync(npm[name], 'utf8')))
  return {
    crate,
    'attodo-sync': sync.version,
    'attodo-atproto': atproto.version,
    "attodo-atproto's attodo-sync": atproto.peerDependencies['attodo-sync'],
    '@orta/attodo': cli.version,
    "@orta/attodo's attodo-sync": cli.dependencies['attodo-sync'],
    "@orta/attodo's attodo-atproto": cli.dependencies['attodo-atproto'],
  }
}

function set(version) {
  writeFileSync(cargoToml, readFileSync(cargoToml, 'utf8').replace(WORKSPACE_VERSION, `$1${version}$3`))
  for (const [name, url] of Object.entries(npm)) {
    const pkg = JSON.parse(readFileSync(url, 'utf8'))
    pkg.version = version
    // The transport is built against, and the CLI runs, the engine of their own release.
    if (name === 'attodo-atproto') pkg.peerDependencies['attodo-sync'] = pkg.devDependencies['attodo-sync'] = version
    if (name === '@orta/attodo') pkg.dependencies['attodo-sync'] = pkg.dependencies['attodo-atproto'] = version
    writeFileSync(url, JSON.stringify(pkg, null, 2) + '\n')
  }
  execFileSync('cargo', ['update', '--workspace', '--offline'], { cwd: new URL('rust', root), stdio: 'inherit' })
  execFileSync('yarn', ['install', '--mode=update-lockfile'], { cwd: root, stdio: 'inherit' })
}

const [arg, tag] = process.argv.slice(2)
if (arg === '--check') {
  const want = tag?.replace(/^v/, '')
  const found = current()
  const wrong = Object.entries(found).filter(([, v]) => v !== want)
  if (wrong.length) {
    console.error(`expected ${want} everywhere:`, found)
    process.exit(1)
  }
  console.log(`all at ${want}`)
} else if (arg) {
  if (!SEMVER.test(arg)) throw new Error(`not a version: ${arg}`)
  set(arg)
  console.log(current())
  console.log(`\nNext: commit, then tag and push it:\n  git tag v${arg} && git push origin v${arg}`)
} else {
  const found = current()
  console.log(found)
  if (new Set(Object.values(found)).size !== 1) process.exit(1)
}
