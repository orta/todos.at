import { mkdir, readFile, rename, writeFile, rm, chmod } from 'node:fs/promises'
import { dirname } from 'node:path'
import { randomBytes } from 'node:crypto'
import type { DeviceJson } from 'attodo-sync'
import type { DeviceStorage } from '../controller.js'

/**
 * Writes a file atomically: to a temporary file next to it, then renamed
 * over it, so a crash leaves either the old or the new contents. Files are
 * readable only by the user (they hold OAuth tokens and keys).
 */
export async function writeFileAtomic(path: string, data: string): Promise<void> {
  await mkdir(dirname(path), { recursive: true, mode: 0o700 })
  const tmp = `${path}.${randomBytes(6).toString('hex')}.tmp`
  try {
    await writeFile(tmp, data, { mode: 0o600 })
    await rename(tmp, path)
  } catch (e) {
    await rm(tmp, { force: true })
    throw e
  }
  await chmod(path, 0o600)
}

export async function readJson<T>(path: string): Promise<T | undefined> {
  try {
    return JSON.parse(await readFile(path, 'utf8')) as T
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code === 'ENOENT') return undefined
    throw e
  }
}

export async function writeJson(path: string, value: unknown): Promise<void> {
  await writeFileAtomic(path, JSON.stringify(value, null, 2) + '\n')
}

/** Keeps a device in the file at `path`, for `Controller`. */
export function fileStorage(path: string): DeviceStorage {
  return {
    load: () => readJson<DeviceJson>(path),
    save: (s) => writeFileAtomic(path, JSON.stringify(s)),
  }
}

/**
 * A key-value store in one JSON file, for the OAuth client's sessions and
 * pending authorizations. Writes are serialized so concurrent token
 * refreshes can't lose each other's updates.
 */
export class JsonFileStore<V> {
  #queue: Promise<unknown> = Promise.resolve()

  constructor(readonly path: string) {}

  async #all(): Promise<Record<string, V>> {
    return (await readJson<Record<string, V>>(this.path)) ?? {}
  }

  #serial<T>(f: () => Promise<T>): Promise<T> {
    const next = this.#queue.then(f, f)
    this.#queue = next.catch(() => {})
    return next
  }

  get(key: string): Promise<V | undefined> {
    return this.#serial(async () => (await this.#all())[key])
  }

  set(key: string, value: V): Promise<void> {
    return this.#serial(async () => {
      const all = await this.#all()
      all[key] = value
      await writeJson(this.path, all)
    })
  }

  del(key: string): Promise<void> {
    return this.#serial(async () => {
      const all = await this.#all()
      delete all[key]
      await writeJson(this.path, all)
    })
  }

  clear(): Promise<void> {
    return this.#serial(() => writeJson(this.path, {}))
  }
}
