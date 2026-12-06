/**
 * The engine's `Transport` over `@atproto/lex-space`. Reads of other accounts'
 * repos go to their PDSes with a space credential and are checked against
 * their hosts' MACs by `SpaceReader`; the engine then verifies op logs and
 * snapshots against those commits itself. Writes go to the user's PDS
 * through their OAuth session.
 *
 * The engine takes plain JSON: record values in their JSON form
 * (`lexToJson`), TIDs and CIDs as strings, and the commit's data as
 * `{ $bytes }`. It checks everything it's sent; a value it can't read fails
 * the call as an invalid response.
 */
import { SpaceClient, SpaceRepoVerificationError } from '@atproto/lex-space'
import { XrpcFetchError, XrpcInvalidResponseError, XrpcResponseError, type AccountAgent } from '@atproto/lex-client'
import type { DidString, NsidString } from '@atproto/lex-client'
import { isValidTid, type SpaceRefString } from '@atproto/syntax'
import { parseCidSafe, type LexValue } from '@atproto/lex-data'
import { jsonToLex, lexToJson } from '@atproto/lex-json'
import type {
  Commit,
  JsonValue,
  OpEntry,
  OpsPage,
  RateLimit,
  RecordPath,
  Result,
  Snapshot,
  Transport,
  TransportError,
  Write,
  WriterEntry,
  WritersPage,
  WriteOk,
} from 'attodo-sync'
import * as lexicons from '../lexicons/index.js'
import { PERSONAL_SPACE, SHARED_SPACE } from './spaces.js'

const WRITERS_PAGE = 100
const OPS_PAGE = 100

function rateLimitOf(headers: Headers | undefined, now = Date.now()): RateLimit | undefined {
  if (!headers) return undefined
  const limit = Number(headers.get('ratelimit-limit'))
  const remaining = Number(headers.get('ratelimit-remaining'))
  const reset = Number(headers.get('ratelimit-reset'))
  if (!headers.has('ratelimit-remaining') || !Number.isFinite(limit) || !Number.isFinite(remaining)) return undefined
  // `RateLimit-Reset` is epoch seconds on the reference PDS.
  return { limit, remaining, resetMs: Number.isFinite(reset) && reset > 0 ? reset * 1000 : now }
}

function retryAfterMs(headers: Headers, now = Date.now()): number {
  const after = headers.get('retry-after')
  if (after) {
    const ms = /^\s*\d+\s*$/.test(after) ? Number(after) * 1000 : new Date(after).getTime() - now
    if (Number.isFinite(ms) && ms > 0) return ms
  }
  const reset = Number(headers.get('ratelimit-reset'))
  if (Number.isFinite(reset) && reset * 1000 > now) return reset * 1000 - now
  return 60_000
}

/** Classifies whatever a lex-space call threw. */
export function toTransportError(e: unknown): TransportError {
  if (e instanceof XrpcResponseError) {
    if (e.status === 429) return { kind: 'rateLimited', retryAfterMs: retryAfterMs(e.headers) }
    if (e.status >= 500) return { kind: 'server', status: e.status, message: e.message }
    return { kind: 'xrpc', status: e.status, error: e.error, message: e.message }
  }
  if (e instanceof XrpcFetchError) return { kind: 'network', message: e.message }
  // A response that doesn't parse, or doesn't match its MAC: try again later.
  if (e instanceof XrpcInvalidResponseError) return { kind: 'server', status: 502, message: e.message }
  if (e instanceof SpaceRepoVerificationError) return { kind: 'server', status: 502, message: e.message }
  if (e instanceof Error && (e.name === 'AbortError' || e.name === 'TimeoutError')) return { kind: 'network', message: e.message }
  // Credential problems surface as XRPC errors from the PDS; anything else is unexpected.
  return { kind: 'network', message: e instanceof Error ? e.message : String(e) }
}

async function call<T>(f: () => Promise<T>): Promise<Result<T>> {
  try {
    return { ok: true, value: await f() }
  } catch (e) {
    return { ok: false, error: toTransportError(e) }
  }
}

/**
 * CIDs as the engine compares them: the canonical string of the parsed CID
 * (CIDv1 in base32), so a host writing another multibase still matches. A
 * string that doesn't parse is kept, and fails verification.
 */
export function canonicalCid(s: string): string {
  return parseCidSafe(s)?.toString() ?? s
}

const json = (v: unknown): JsonValue => lexToJson(v as LexValue) as JsonValue

function commitOf(c: { ver: number; repo: string; space: string; rev: string; data: Uint8Array }): Commit {
  return { ver: c.ver, repo: c.repo, space: c.space, rev: c.rev, data: json(c.data) as { $bytes: string } }
}

function spaceTypeOf(space: string): typeof lexicons.at.todos.personalSpace | typeof lexicons.at.todos.sharedSpace {
  const type = space.split('/')[2]
  if (type === PERSONAL_SPACE) return lexicons.at.todos.personalSpace
  if (type === SHARED_SPACE) return lexicons.at.todos.sharedSpace
  throw new TypeError(`not an attodo space: ${space}`)
}

export class LexSpaceTransport implements Transport {
  private clients = new Map<string, SpaceClient>()

  constructor(
    readonly agent: AccountAgent,
    private readonly fetch?: typeof globalThis.fetch,
  ) {}

  /** One client per space, so its space credential is reused. */
  client(space: string): SpaceClient {
    let c = this.clients.get(space)
    if (!c) {
      const opts: SpaceClient.OpenSpaceOptions = { agent: this.agent }
      if (this.fetch) opts.fetch = this.fetch
      const ns = spaceTypeOf(space)
      const ref = space as SpaceRefString
      // Two calls, so each is typed by its own space type.
      c = (
        ns === lexicons.at.todos.personalSpace
          ? SpaceClient.openSpace(lexicons.at.todos.personalSpace, ref, opts)
          : SpaceClient.openSpace(lexicons.at.todos.sharedSpace, ref, opts)
      ) as unknown as SpaceClient
      this.clients.set(space, c)
    }
    return c
  }

  listWriters(space: string, since: string | undefined, cursor: string | undefined): Promise<Result<WritersPage>> {
    return call(async () => {
      // The cursor is a space revision: resume after the later of the two
      // (TIDs sort as strings).
      const c = cursor && isValidTid(cursor) ? cursor : undefined
      const after = since !== undefined && c !== undefined ? (since > c ? since : c) : (since ?? c)
      const { body } = await this.client(space).listWriters({
        limit: WRITERS_PAGE,
        ...(after !== undefined ? { cursor: after } : {}),
      })
      const entries: WriterEntry[] = []
      for (const r of body.repos as { $type?: string; repo: string; spaceRev: string; repoRev?: string }[]) {
        if (r.$type === 'com.atproto.space.defs#repoWrite') {
          entries.push({ repo: r.repo, spaceRev: r.spaceRev, repoRev: r.repoRev ?? '' })
        } else if (r.$type === 'com.atproto.space.defs#repoRemoved') {
          entries.push({ repo: r.repo, spaceRev: r.spaceRev })
        }
        // Entries of a kind this version doesn't know are skipped.
      }
      return body.cursor ? { entries, cursor: body.cursor } : { entries }
    })
  }

  listRepoOps(space: string, repo: string, since: string, cursor: string | undefined): Promise<Result<OpsPage>> {
    return call(async () => {
      const { body } = await this.client(space).listRepoOps({
        repo: repo as DidString,
        since,
        limit: OPS_PAGE,
        ...(cursor ? { cursor } : {}),
      })
      const ops: OpEntry[] = body.ops.map((o) => {
        const op: OpEntry = { rev: o.rev, path: { collection: o.collection, rkey: o.rkey } }
        if (o.cid) op.cid = canonicalCid(o.cid)
        if (o.prev) op.prev = canonicalCid(o.prev)
        if (o.value !== undefined) op.value = json(o.value)
        return op
      })
      const page: OpsPage = { ops, commit: commitOf(body.commit) }
      if (body.cursor) page.cursor = body.cursor
      return page
    })
  }

  getRecord(space: string, repo: string, path: RecordPath): Promise<Result<{ cid: string; value: JsonValue } | undefined>> {
    return call(async () => {
      try {
        const { body } = await this.client(space).getRecord(path.collection as NsidString, path.rkey, { repo: repo as DidString })
        return { cid: canonicalCid(body.cid), value: json(body.value) }
      } catch (e) {
        if (e instanceof XrpcResponseError && e.error === 'RecordNotFound') return undefined
        throw e
      }
    })
  }

  getSnapshot(space: string, repo: string): Promise<Result<Snapshot>> {
    return call(async () => {
      const snap = await this.client(space).getRepoSnapshot({ repo: repo as DidString })
      return {
        commit: commitOf(snap.commit),
        records: snap.records.map((r) => ({
          path: { collection: r.collection, rkey: r.rkey },
          cid: canonicalCid(r.cid.toString()),
          value: json(r.record),
        })),
      }
    })
  }

  applyWrites(space: string, writes: Write[]): Promise<Result<WriteOk>> {
    return call(async () => {
      // Written as built: the high-water copy keeps other apps' data, which
      // the typed helper's client-side validation might reject.
      const ops = writes.map((w) => {
        const base = { collection: w.path.collection, rkey: w.path.rkey }
        if (w.action === 'delete') return { $type: 'com.atproto.space.applyWrites#delete', ...base }
        return { $type: `com.atproto.space.applyWrites#${w.action}`, ...base, value: jsonToLex(w.value) }
      })
      const res = await this.client(space).applyWrites(() => ops as SpaceClient.WriteOperation[])
      const rateLimit = rateLimitOf(res.headers)
      return rateLimit ? { rateLimit } : {}
    })
  }
}
