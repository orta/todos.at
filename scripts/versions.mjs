// The crate and both npm packages are released together, at one version.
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
  '@orta/attodo': new URL('node/package.json', root),
}
const SEMVER = /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/

// The `version` line of `[workspace.package]`.
const WORKSPACE_VERSION = /(\[workspace\.package\][^[]*?\nversion = ")([^"]+)(")/

function current() {
  const crate = WORKSPACE_VERSION.exec(readFileSync(cargoToml, 'utf8'))?.[2]
  const sync = JSON.parse(readFileSync(npm['attodo-sync'], 'utf8'))
  const cli = JSON.parse(readFileSync(npm['@orta/attodo'], 'utf8'))
  return { crate, 'attodo-sync': sync.version, '@orta/attodo': cli.version, "@orta/attodo's attodo-sync": cli.dependencies['attodo-sync'] }
}

function set(version) {
  writeFileSync(cargoToml, readFileSync(cargoToml, 'utf8').replace(WORKSPACE_VERSION, `$1${version}$3`))
  for (const [name, url] of Object.entries(npm)) {
    const pkg = JSON.parse(readFileSync(url, 'utf8'))
    pkg.version = version
    // The CLI runs the engine of its own release.
    if (name === '@orta/attodo') pkg.dependencies['attodo-sync'] = version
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
