/**
 * The app around the sync engine: one device for the signed-in account, its
 * spaces, a sync loop, saving to disk, and the to-do operations the TUI
 * offers. The engine is `attodo-sync`, the Rust engine compiled to
 * WebAssembly; everything about to-dos (what "complete" or "today" means,
 * what each list holds) is decided there, so every app on it agrees.
 *
 * Concurrency: syncs run one at a time. Edits apply at once, even while a
 * sync is waiting on the network: the engine holds the device only between
 * its awaits and keeps what was edited meanwhile
 * (`rust/attodo-sync/tests/interleaving.rs`).
 */
import { randomBytes, randomInt } from 'node:crypto'
import { EventEmitter } from 'node:events'
import {
  Device,
  type DeviceJson,
  type EditFailure,
  type Listed,
  type Lists,
  type ObjectRef,
  type Row,
  type SpaceInfo as EngineSpaceInfo,
  type SyncReport,
  type Transport,
  type When,
} from 'attodo-sync'

export type { DeviceJson, Listed, Lists, ObjectRef, Row, Transport, When }

export type ListName = keyof Lists

/** A space, with the last sync's problem with it, if any. */
export type SpaceInfo = EngineSpaceInfo & { error?: string }

export type Status = {
  syncing: boolean
  lastSyncMs?: number
  /** The last sync's problem, if any, by space (or `discover`). */
  errors: Map<string, string>
  /** Changes not yet on the server. */
  pending: number
  /** Edits the hosts refused (§8.5), newest last. */
  rejected: string[]
}

export type Spaces = { personal: string; shared: string[] }

export type ControllerOptions = {
  me: string
  transport: Transport
  /** Finds the user's spaces (creating the personal one). */
  discover: () => Promise<Spaces>
  /** Loads and saves the device; omit to keep it in memory. */
  storage?: { load(): Promise<DeviceJson | undefined>; save(state: DeviceJson): Promise<void> }
  /** Epoch microseconds. */
  now?: () => number
  /** The viewer's local date, `YYYY-MM-DD`. */
  today?: () => string
  /** How often to sync, in ms (0: never on its own). */
  pollMs?: number
  /** How long after an edit to flush it, in ms. */
  flushDelayMs?: number
}

const pad = (n: number, width = 2) => String(n).padStart(width, '0')

/** The local date of `d`, `YYYY-MM-DD`. */
export function localToday(d = new Date()): string {
  return `${pad(d.getFullYear(), 4)}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
}

/** `date` (`YYYY-MM-DD`) moved by `n` days. */
export function addDays(date: string, n: number): string {
  const [y, m, d] = date.split('-').map(Number) as [number, number, number]
  const t = new Date(0)
  t.setUTCFullYear(y, m - 1, d + n)
  return `${pad(t.getUTCFullYear(), 4)}-${pad(t.getUTCMonth() + 1)}-${pad(t.getUTCDate())}`
}

/** Whether the engine refused an edit; `code` says why (`ReadOnly`, `TooLarge`…). */
export function isEditFailure(e: unknown): e is EditFailure {
  return e instanceof Error && e.name === 'EditFailure'
}

function isSyncFailure(e: unknown): e is Error {
  return e instanceof Error && e.name === 'SyncFailure'
}

export class Controller extends EventEmitter<{ change: []; status: [] }> {
  readonly device: Device
  readonly status: Status = { syncing: false, errors: new Map(), pending: 0, rejected: [] }
  private syncing: Promise<void> = Promise.resolve()
  private pollTimer: NodeJS.Timeout | undefined
  private flushTimer: NodeJS.Timeout | undefined
  private saveTimer: NodeJS.Timeout | undefined
  private saving: Promise<void> = Promise.resolve()
  private closed = false

  private constructor(
    private readonly opts: ControllerOptions,
    device: Device,
  ) {
    super()
    this.device = device
    this.status.pending = device.pending()
  }

  static async open(opts: ControllerOptions): Promise<Controller> {
    const saved = await opts.storage?.load()
    const device = saved && saved.me === opts.me ? Device.fromJson(saved) : new Device(opts.me, randomInt(1024), randomBytes(8).readBigUInt64BE())
    return new Controller(opts, device)
  }

  get me(): string {
    return this.device.me
  }

  private nowMicros(): number {
    return this.opts.now?.() ?? Date.now() * 1000
  }

  today(): string {
    return this.opts.today?.() ?? localToday()
  }

  /** Starts syncing: now, then every `pollMs`. */
  start(): Promise<void> {
    const first = this.sync()
    const every = this.opts.pollMs ?? 30_000
    if (every > 0) this.pollTimer = setInterval(() => void this.sync(), every)
    return first
  }

  async close(): Promise<void> {
    this.closed = true
    clearInterval(this.pollTimer)
    clearTimeout(this.flushTimer)
    await this.syncing
    clearTimeout(this.saveTimer)
    await this.save()
  }

  // ---------------------------------------------------------------- spaces

  personalSpace(): string | undefined {
    return this.device.personalSpace()
  }

  spaces(): SpaceInfo[] {
    return this.device.spaces().map((s) => {
      const error = this.status.errors.get(s.space)
      return error ? { ...s, error } : s
    })
  }

  /** "Personal", a shared list's title (§3.4), or else its key. */
  spaceTitle(space: string): string {
    return this.device.spaceTitle(space)
  }

  private async discover(): Promise<void> {
    const found = await this.opts.discover()
    this.device.addSpace(found.personal, 'personal')
    for (const s of found.shared) this.device.addSpace(s, 'shared')
  }

  // ---------------------------------------------------------------- sync

  /** One round: find spaces, then sync each. Rounds never overlap. */
  sync(): Promise<void> {
    const round = this.syncing.then(() => this.round())
    this.syncing = round.catch(() => {})
    return round
  }

  private async round(): Promise<void> {
    if (this.closed) return
    this.status.syncing = true
    this.emit('status')
    try {
      try {
        await this.discover()
        this.status.errors.delete('discover')
      } catch (e) {
        // Offline: sync the spaces already known.
        this.status.errors.set('discover', e instanceof Error ? e.message : String(e))
      }
      for (const { space } of this.device.spaces()) {
        try {
          this.report(space, await this.device.syncSpace(this.opts.transport, space, this.nowMicros()))
        } catch (e) {
          if (!isSyncFailure(e)) throw e
          this.status.errors.set(space, e.message)
        }
        this.emit('change')
      }
      this.status.lastSyncMs = Date.now()
      // Repeating to-dos that came due (§7), after hearing of any that
      // another device made.
      if (this.device.materializeRepeats(this.today(), this.nowMicros()).length) this.edited()
    } finally {
      this.status.syncing = false
      this.status.pending = this.device.pending()
      this.emit('status')
      this.scheduleSave()
    }
  }

  private report(space: string, { pull, flush }: SyncReport): void {
    const problems: string[] = []
    for (const f of pull.failed) problems.push(`${f.repo}: ${f.error.message}`)
    if (flush.stopped) problems.push(flush.stopped.message)
    if (flush.oversized.length) problems.push(`${flush.oversized.length} record(s) too large to save`)
    for (const r of flush.rejected) this.status.rejected.push(`${r.title ?? r.path.rkey}: ${r.error}`)
    if (problems.length) this.status.errors.set(space, problems.join('; '))
    else this.status.errors.delete(space)
  }

  // ---------------------------------------------------------------- saving

  private scheduleSave(): void {
    if (!this.opts.storage) return
    clearTimeout(this.saveTimer)
    this.saveTimer = setTimeout(() => void this.save(), 250)
  }

  /** Writes the device to storage; saves never overlap, and each writes the latest state. */
  save(): Promise<void> {
    const storage = this.opts.storage
    if (!storage) return Promise.resolve()
    const next = this.saving.then(() => storage.save(this.device.toJson()))
    this.saving = next.catch(() => {})
    return next
  }

  /** After an edit: show it, save it, and flush it soon. */
  private edited(): void {
    this.status.pending = this.device.pending()
    this.emit('change')
    this.emit('status')
    this.scheduleSave()
    if (this.closed) return
    clearTimeout(this.flushTimer)
    this.flushTimer = setTimeout(() => void this.sync(), this.opts.flushDelayMs ?? 1500)
  }

  // ---------------------------------------------------------------- reading

  lists(): Lists {
    return this.device.lists(this.today())
  }

  /** Every active to-do and project of one space, for its own list. */
  spaceList(space: string): Listed[] {
    return this.device.spaceList(space)
  }

  /** The rows of a list, read in one pass over the replica. */
  rows(listed: Listed[]): Row[] {
    return this.device.rows(listed, this.today())
  }

  // ---------------------------------------------------------------- editing

  private edit<T>(f: (now: number) => T): T {
    const out = f(this.nowMicros())
    this.edited()
    return out
  }

  /**
   * Adds a to-do: to the personal space, or a shared list. `inbox` only
   * means something in the personal space; a shared to-do starts `anytime`.
   */
  add(title: string, when: When, space?: string): ObjectRef {
    const target = space ?? this.personalSpace()
    if (target === undefined) {
      // Before the first sync has found the personal space.
      throw Object.assign(new Error('Your personal space has not been found yet.'), { name: 'EditFailure', code: 'UnknownSpace' })
    }
    return this.edit((now) => this.device.addTodo(target, title, when, this.today(), now))
  }

  setTitle(ref: ObjectRef, title: string): void {
    this.edit((now) => this.device.setTitle(ref, title, now))
  }

  setNotes(ref: ObjectRef, notes: string): void {
    this.edit((now) => this.device.setNotes(ref, notes, now))
  }

  /** Completes an open to-do, or reopens a closed one. */
  toggleDone(ref: ObjectRef): void {
    this.edit((now) => this.device.toggleDone(ref, now))
  }

  /**
   * When to do something (§6.1): an object's own schedule in the personal
   * space; in a shared one, the user's plan, so it changes nothing for the
   * others.
   */
  schedule(ref: ObjectRef, when: When): void {
    this.edit((now) => this.device.schedule(ref, when, this.today(), now))
  }

  trash(ref: ObjectRef, trashed = true): void {
    this.edit((now) => this.device.trash(ref, trashed, now))
  }

  /** Deletes for good (§5.6): every app stops showing it. */
  deleteForever(ref: ObjectRef): void {
    this.edit((now) => this.device.deleteForever(ref, now))
  }
}
