// Builds the package from the crate: the engine for Node (CommonJS, which
// loads its WebAssembly synchronously) and for browsers and bundlers (an ES
// module; `web/index.js` loads the WebAssembly before it exports anything,
// so both are used the same way). Needs wasm-pack.
import { execFileSync } from 'node:child_process'
import { rmSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const crate = fileURLToPath(new URL('../../rust/attodo-wasm', import.meta.url))
// One codegen unit with LTO: about a fifth smaller.
const env = { ...process.env, CARGO_PROFILE_RELEASE_LTO: 'true', CARGO_PROFILE_RELEASE_CODEGEN_UNITS: '1' }

for (const [target, dir, type] of [
  ['nodejs', 'node', 'commonjs'],
  ['web', 'web', 'module'],
]) {
  execFileSync('wasm-pack', ['build', crate, '--release', '--target', target, '--out-dir', fileURLToPath(new URL(dir, import.meta.url)), '--out-name', 'attodo_sync', '--no-pack'], {
    cwd: crate, // for rust-toolchain.toml
    stdio: 'inherit',
    env,
  })
  // wasm-pack's ignores everything, which would keep it out of the package.
  rmSync(new URL(`${dir}/.gitignore`, import.meta.url), { force: true })
  writeFileSync(new URL(`${dir}/package.json`, import.meta.url), JSON.stringify({ type }) + '\n')
}

// Browsers: load first, then export, so no one has to call `init`.
writeFileSync(
  new URL('web/index.js', import.meta.url),
  "import init from './attodo_sync.js'\n\nawait init()\n\nexport * from './attodo_sync.js'\n",
)
writeFileSync(new URL('web/index.d.ts', import.meta.url), "export * from './attodo_sync.js'\n")
