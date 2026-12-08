/**
 * The app around the sync engine, without its UI: one device for the
 * signed-in account, its spaces, a sync loop, saving, and edits that are
 * shown, saved and sent. Everything about to-dos (what "complete" or "today"
 * means, what each list holds) is decided in the engine, `attodo-sync`, so
 * every app on it agrees. It works in browsers and in Node.
 *
 * Concurrency: syncs run one at a time. Edits apply at once, even while a
 * sync is waiting on the network: the engine holds the device only between
 * its awaits and keeps what was edited meanwhile
 * (`rust/attodo-sync/tests/interleaving.rs`).
 */
import type {
  Device,
  DeviceJson,
  EditFailure,
  Listed,
  Lists,
  ObjectRef,
  Row,
  SpaceInfo as EngineSpaceInfo,
  SyncReport,
  Transport,
  When,
} from 'attodo-sync'
import type { Spaces } from './spaces.js'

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

/** Where a device is kept between runs. */
export type DeviceStorage = { load(): Promise<DeviceJson | undefined>; save(state: DeviceJson): Promise<void> }

export type ControllerOptions = {
  /** The account's DID. */
  me: string
  transport: Transport
  /** Finds the user's spaces, creating the personal one: `() => findSpaces(agent)`. */
  discover: () => Promise<Spaces>
  /** Loads and saves the device; omit to keep it in memory. */
  storage?: DeviceStorage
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

/** The saved device, or a new one with a random clock id and seed. */
async function openDevice(me: string, saved: DeviceJson | undefined): Promise<Device> {
  // Here, so that importing this package doesn't load the WebAssembly.
  const { Device } = await import('attodo-sync')
  if (saved && saved.me === me) return Device.fromJson(saved)
  const [clock, hi, lo] = crypto.getRandomValues(new Uint32Array(3)) as unknown as [number, number, number]
  return new Device(me, clock % 1024, (BigInt(hi) << 32n) | BigInt(lo))
}

type Timer = ReturnType<typeof setTimeout>

/** `change`: the to-dos may have changed. `status`: `Controller.status` has. */
export type ControllerEvent = 'change' | 'status'

export class Controller {
  readonly device: Device
  readonly status: Status = { syncing: false, errors: new Map(), pending: 0, rejected: [] }
  private readonly listeners = { change: new Set<() => void>(), status: new Set<() => void>() }
  private syncing: Promise<void> = Promise.resolve()
  private pollTimer: Timer | undefined
  private flushTimer: Timer | undefined
  private saveTimer: Timer | undefined
  private saving: Promise<void> = Promise.resolve()
  private closed = false

  private constructor(
    private readonly opts: ControllerOptions,
    device: Device,
  ) {
    this.device = device
    this.status.pending = device.pending()
  }

  /** Loads the account's device, or makes one. Call `start` to sync. */
  static async open(opts: ControllerOptions): Promise<Controller> {
    return new Controller(opts, await openDevice(opts.me, await opts.storage?.load()))
  }

  /** Calls `listener` on each `event`. Returns a function that stops it. */
  on(event: ControllerEvent, listener: () => void): () => void {
    this.listeners[event].add(listener)
    return () => void this.listeners[event].delete(listener)
  }

  private emit(event: ControllerEvent): void {
    for (const listener of [...this.listeners[event]]) listener()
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

  /** Waits for the sync that's running, if any, then saves. */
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

  /**
   * Makes any change `Device` can, then shows it, saves it and sends it
   * soon: `c.edit((d, now) => d.set(ref, 'deadline', '2026-12-24', now))`.
   */
  edit<T>(f: (device: Device, nowMicros: number) => T): T {
    try {
      return f(this.device, this.nowMicros())
    } finally {
      this.edited() // also if it threw after some of its changes
    }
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
    return this.edit((d, now) => d.addTodo(target, title, when, this.today(), now))
  }

  setTitle(ref: ObjectRef, title: string): void {
    this.edit((d, now) => d.setTitle(ref, title, now))
  }

  setNotes(ref: ObjectRef, notes: string): void {
    this.edit((d, now) => d.setNotes(ref, notes, now))
  }

  /** Completes an open to-do, or reopens a closed one. */
  toggleDone(ref: ObjectRef): void {
    this.edit((d, now) => d.toggleDone(ref, now))
  }

  /**
   * When to do something (§6.1): an object's own schedule in the personal
   * space; in a shared one, the user's plan, so it changes nothing for the
   * others.
   */
  schedule(ref: ObjectRef, when: When): void {
    this.edit((d, now) => d.schedule(ref, when, this.today(), now))
  }

  trash(ref: ObjectRef, trashed = true): void {
    this.edit((d, now) => d.trash(ref, trashed, now))
  }

  /** Deletes for good (§5.6): every app stops showing it. */
  deleteForever(ref: ObjectRef): void {
    this.edit((d, now) => d.deleteForever(ref, now))
  }
}
