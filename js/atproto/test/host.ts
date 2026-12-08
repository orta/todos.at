/**
 * A fake atproto network for the transport's tests: one PDS that hosts every
 * account and every space, built from `@atproto/space`'s own host-side code.
 * It issues real space credentials, signs real response MACs and keeps real
 * commits (LtHash over CIDs), so `@atproto/lex-space` and the engine check
 * everything they would check against a real host. Accounts' DID documents
 * come from a fake `plc.directory`.
 */
import { P256Keypair } from '@atproto/crypto'
import type { AccountAgent } from '@atproto/lex-client'
import type { Cid, LexMap } from '@atproto/lex-data'
import { jsonToLex, lexToJson } from '@atproto/lex-json'
import type { AtUriString, DidString, SpaceRefString } from '@atproto/syntax'
import {
  COMMIT_MAC_PROFILE,
  RECORD_MAC_PROFILE,
  RepoCommit,
  createCommitMacHeaders,
  createRecordMacHeaders,
  createSpaceCredential,
  decapsulate,
  parseMacRequest,
  parseSpaceToken,
  serializeRecord,
  verifyCredentialSig,
  writeRepoStar,
  type MacProfile,
} from '@atproto/space'

export const PDS = 'https://pds.test'

type StoredRecord = { cid: Cid; value: LexMap; bytes: Uint8Array }
type Op = { rev: string; collection: string; rkey: string; cid: string | null; prev: string | null }
type Repo = { records: Map<string, StoredRecord>; ops: Op[]; commit: RepoCommit; rev: string }
type Space = {
  authority: string
  type: string
  /** Who may write; undefined for anyone, as in a personal space (which only its owner writes). */
  writers: Set<string> | undefined
  repos: Map<string, Repo>
  /** Each writer's latest write, by repo, at a space revision. */
  writes: Map<string, { spaceRev: string; repoRev: string }>
}

/** An XRPC error, as a host answers it. */
export function xrpcError(status: number, error: string, message = error, headers: Record<string, string> = {}): Response {
  return Response.json({ error, message }, { status, headers })
}

/**
 * Whether `scope` grants `read_self` on every space of a type and authority,
 * as `@atproto/oauth-scopes`' `SpacePermission` decides it. A `space:` grant's
 * authority is `self` (the user) unless it names one, its skey is `*`, and
 * its actions are read, create, update and delete, where read covers
 * read_self.
 */
function grantsReadSelf(scope: string, did: string, target: { spaceType: string; authority: string }): boolean {
  return scope.split(' ').some((value) => {
    if (!value.startsWith('space:')) return false
    const [type, query = ''] = value.slice('space:'.length).split('?') as [string, string?]
    const params = new URLSearchParams(query)
    const authority = params.get('authority') ?? 'self'
    const actions = params.getAll('action').length ? params.getAll('action') : ['read', 'create', 'update', 'delete']
    if (type !== '*' && type !== target.spaceType) return false
    const granted = authority === 'self' ? did : authority
    if (granted !== '*' && granted !== target.authority) return false
    if ((params.get('skey') ?? '*') !== '*') return false
    return actions.includes('read') || actions.includes('read_self')
  })
}

// No parameter properties here: Node runs this file as it is, for the Swift
// package's tests (swift/Tests/fake-host.mjs).
class Refusal extends Error {
  readonly response: Response
  constructor(response: Response) {
    super('refused')
    this.response = response
  }
}

const S32 = '234567abcdefghijklmnopqrstuvwxyz'

export class FakeHost {
  private readonly keys = new Map<string, P256Keypair>()
  private readonly spaces = new Map<string, Space>()
  private clock = 0n
  private readonly next = new Map<string, Response | 'lose'>()
  /** When set, every request fails before reaching the host. */
  offline = false
  /** When set, MACs are made with the wrong secret. */
  tamperMacs = false
  /** At most this many spaces in a page of `listSpaces`. */
  spacesPageSize = 50
  /** What each request was, and whom it was authenticated as: an OAuth session's DID, or a credential's audience. */
  readonly log: { nsid: string; oauth?: string; audience?: string }[] = []
  /** `RateLimit-*` headers sent with every `applyWrites`. */
  rateLimit: Record<string, string> = {}
  /**
   * The scope every OAuth session was granted. When set, `listSpaces` checks
   * it as the reference PDS does; when not, it lets everything through.
   */
  scope?: string

  private constructor() {}

  /** A host for these accounts, each with its own `#atproto_kem` key. */
  static async create(dids: string[]): Promise<FakeHost> {
    const host = new FakeHost()
    for (const did of dids) host.keys.set(did, await P256Keypair.create())
    return host
  }

  createSpace(space: string, writers?: string[]): void {
    const [, authority, type] = space.split('/') as [string, string, string]
    if (!this.keys.has(authority)) throw new Error(`no keys for ${authority}`)
    this.spaces.set(space, { authority, type, writers: writers && new Set(writers), repos: new Map(), writes: new Map() })
  }

  /** Answers the next request for `nsid` with `response`, or (`'lose'`) applies it and fails as if the answer was lost. */
  failNext(nsid: string, response: Response | 'lose'): void {
    this.next.set(nsid, response)
  }

  /** The user's OAuth session, as `@atproto/lex-client` takes it. */
  agent(did: string): AccountAgent {
    return { did: did as AccountAgent['did'], fetchHandler: (path, init) => this.handle(new Request(new URL(path, PDS), init), did) }
  }

  /** Every other request: DID documents, and requests made with space credentials. */
  readonly fetch: typeof globalThis.fetch = (input, init) => this.handle(new Request(input, init))

  private async handle(request: Request, oauth?: string): Promise<Response> {
    if (this.offline) throw new TypeError('fetch failed')
    const url = new URL(request.url)
    if (url.origin === 'https://plc.directory') return this.didDocument(decodeURIComponent(url.pathname.slice(1)))
    if (url.origin !== PDS || !url.pathname.startsWith('/xrpc/')) return new Response('not found', { status: 404 })
    const nsid = url.pathname.slice('/xrpc/'.length)
    const canned = this.next.get(nsid)
    if (canned instanceof Response) {
      this.next.delete(nsid)
      return canned
    }
    try {
      const response = await this.xrpc(nsid, url.searchParams, request, oauth)
      if (canned === 'lose') {
        this.next.delete(nsid)
        throw new TypeError('the connection was reset')
      }
      return response
    } catch (e) {
      if (e instanceof Refusal) return e.response
      throw e
    }
  }

  private async didDocument(did: string): Promise<Response> {
    const key = this.keys.get(did)
    if (!key) return new Response('not found', { status: 404 })
    return Response.json({
      '@context': ['https://www.w3.org/ns/did/v1', 'https://w3id.org/security/multikey/v1'],
      id: did,
      alsoKnownAs: [],
      verificationMethod: [{ id: `${did}#atproto_kem`, type: 'Multikey', controller: did, publicKeyMultibase: key.did().slice('did:key:'.length) }],
      service: [{ id: '#atproto_pds', type: 'AtprotoPersonalDataServer', serviceEndpoint: PDS }],
    })
  }

  private async xrpc(nsid: string, params: URLSearchParams, request: Request, oauth: string | undefined): Promise<Response> {
    const p = (k: string) => params.get(k) ?? undefined
    const body = request.method === 'POST' ? ((await request.json()) as Record<string, unknown>) : {}
    switch (nsid) {
      case 'com.atproto.space.getDelegationToken': {
        this.log.push({ nsid, oauth: this.signedIn(oauth) })
        return Response.json({ token: `delegation for ${p('space')}` })
      }
      case 'com.atproto.space.authorizeSpaceSync': {
        const space = this.space(String(body.space))
        if (!body.delegationToken) throw new Refusal(xrpcError(400, 'InvalidDelegationToken'))
        const credential = await createSpaceCredential({
          iss: space.authority as DidString,
          sub: String(body.space) as SpaceRefString,
          keyId: String(body.credentialKey) as `did:key:${string}`,
          keypair: this.keys.get(space.authority)!,
        })
        this.log.push({ nsid })
        return Response.json({ credential })
      }
      case 'com.atproto.space.listWriters': {
        const space = this.space(p('space'))
        this.log.push({ nsid, audience: await this.credential(request, space.authority) })
        const after = p('cursor') ?? ''
        const limit = Number(p('limit') ?? 100)
        const page = [...space.writes].filter(([, w]) => w.spaceRev > after).sort(([, a], [, b]) => (a.spaceRev < b.spaceRev ? -1 : 1))
        const repos = page.slice(0, limit).map(([repo, w]) => ({
          $type: 'com.atproto.space.defs#repoWrite',
          repo,
          repoRev: w.repoRev,
          data: space.repos.get(repo)!.commit.setHash.digest(),
          spaceRev: w.spaceRev,
        }))
        const more = page.length > limit
        return Response.json(lexToJson({ repos, ...(more ? { cursor: repos.at(-1)!.spaceRev } : {}) }))
      }
      case 'com.atproto.space.listRepoOps': {
        const [space, repoDid, repo] = this.repo(p('space'), p('repo'))
        this.log.push({ nsid, ...(await this.reader(request, repoDid, oauth)) })
        const after = [p('since'), p('cursor')].filter((s) => s !== undefined).sort().at(-1) ?? ''
        const limit = Number(p('limit') ?? 100)
        const page = repo.ops.filter((o) => o.rev > after)
        const ops = page.slice(0, limit).map((o) => {
          const current = repo.records.get(`${o.collection}/${o.rkey}`)
          return { ...o, ...(o.cid && current?.cid.toString() === o.cid ? { value: current.value } : {}) }
        })
        const commit = this.commit(space, repoDid, repo)
        const headers = await this.mac(request, COMMIT_MAC_PROFILE, repoDid, (params) => createCommitMacHeaders(commit, params))
        const more = page.length > limit
        return Response.json(lexToJson({ ops, commit, ...(more ? { cursor: ops.at(-1)!.rev } : {}) }), { headers })
      }
      case 'com.atproto.space.getRecord': {
        const [space, repoDid, repo] = this.repo(p('space'), p('repo'))
        this.log.push({ nsid, ...(await this.reader(request, repoDid, oauth)) })
        const record = repo.records.get(`${p('collection')}/${p('rkey')}`)
        if (!record) throw new Refusal(xrpcError(400, 'RecordNotFound', 'Could not locate record'))
        const uri = `${p('space')}/${repoDid}/${p('collection')}/${p('rkey')}`
        const headers = await this.mac(request, RECORD_MAC_PROFILE, repoDid, (params) => createRecordMacHeaders(uri as AtUriString, record.cid, params))
        void space
        return Response.json(lexToJson({ uri, cid: record.cid.toString(), value: record.value }), { headers })
      }
      case 'com.atproto.space.listRecords': {
        const [, repoDid, repo] = this.repo(p('space'), p('repo'))
        this.log.push({ nsid, ...(await this.reader(request, repoDid, oauth)) })
        const after = p('cursor') ?? ''
        const limit = Number(p('limit') ?? 50)
        const page = [...repo.records]
          .filter(([path]) => path > after && (!p('collection') || path.startsWith(`${p('collection')}/`)))
          .sort(([a], [b]) => (a < b ? -1 : 1))
        const records = page.slice(0, limit).map(([path, r]) => {
          const [collection, rkey] = path.split('/') as [string, string]
          return { collection, rkey, cid: r.cid.toString(), ...(p('excludeValues') === 'true' ? {} : { value: r.value }) }
        })
        const more = page.length > limit
        return Response.json(lexToJson({ records, ...(more ? { cursor: page[limit - 1]![0] } : {}) }))
      }
      case 'com.atproto.space.getLatestCommit': {
        const [space, repoDid, repo] = this.repo(p('space'), p('repo'))
        this.log.push({ nsid, ...(await this.reader(request, repoDid, oauth)) })
        const commit = this.commit(space, repoDid, repo)
        const headers = await this.mac(request, COMMIT_MAC_PROFILE, repoDid, (params) => createCommitMacHeaders(commit, params))
        return Response.json(lexToJson({ commit }), { headers })
      }
      case 'com.atproto.space.getRepo': {
        const [space, repoDid, repo] = this.repo(p('space'), p('repo'))
        this.log.push({ nsid, ...(await this.reader(request, repoDid, oauth)) })
        const commit = this.commit(space, repoDid, repo)
        const records = [...repo.records].map(([path, r]) => {
          const [collection, rkey] = path.split('/') as [string, string]
          return { collection: collection as `${string}.${string}.${string}`, rkey, bytes: r.bytes }
        })
        const chunks: Uint8Array[] = []
        for await (const chunk of writeRepoStar(commit, records)) chunks.push(chunk)
        const headers = await this.mac(request, COMMIT_MAC_PROFILE, repoDid, (params) => createCommitMacHeaders(commit, params))
        headers.set('content-type', 'application/vnd.dasl.star')
        return new Response(new Blob(chunks as BlobPart[]), { headers })
      }
      case 'com.atproto.space.applyWrites': {
        const did = this.signedIn(oauth)
        this.log.push({ nsid, oauth: did })
        const space = this.space(String(body.space))
        if (body.repo !== did) throw new Refusal(xrpcError(403, 'NotAuthorized'))
        if (space.writers && !space.writers.has(did)) throw new Refusal(xrpcError(403, 'NotAuthorized', 'not a writer'))
        await this.apply(space, did, body.writes as { $type: string; collection: string; rkey: string; value?: unknown }[])
        return Response.json({}, { headers: this.rateLimit })
      }
      case 'com.atproto.space.listSpaces': {
        const did = this.signedIn(oauth)
        this.log.push({ nsid, oauth: did })
        const type = p('spaceType')
        const spaceDid = p('spaceDid')
        // As the reference PDS: there's no one space to check, so the filters
        // are the target, and listing needs `read_self` on all of it.
        const target = { spaceType: type ?? '*', authority: spaceDid ?? '*' }
        if (this.scope !== undefined && !grantsReadSelf(this.scope, did, target)) {
          const needed = `space:${target.spaceType}?authority=${target.authority}&action=read_self`
          throw new Refusal(xrpcError(403, 'ScopeMissingError', `Missing required scope "${needed}"`))
        }
        const mine = [...this.spaces]
          .filter(([, s]) => (s.authority === did || s.repos.has(did)) && (!type || s.type === type) && (!spaceDid || s.authority === spaceDid))
          .map(([ref]) => ref)
          .sort()
        const start = Number(p('cursor') ?? 0)
        const end = start + Math.min(Number(p('limit') ?? 50), this.spacesPageSize)
        const spaces = mine.slice(start, end).map((space) => ({ space }))
        return Response.json({ spaces, ...(end < mine.length ? { cursor: String(end) } : {}) })
      }
      case 'com.atproto.space.createSpace': {
        const did = this.signedIn(oauth)
        this.log.push({ nsid, oauth: did })
        const ref = `at:space/${did}/${String(body.spaceType)}/${String(body.skey ?? 'self')}`
        if (this.spaces.has(ref)) throw new Refusal(xrpcError(400, 'SpaceAlreadyExists'))
        this.createSpace(ref)
        return Response.json({ space: ref })
      }
      default:
        return xrpcError(501, 'MethodNotImplemented', nsid)
    }
  }

  private signedIn(oauth: string | undefined): string {
    if (!oauth) throw new Refusal(xrpcError(401, 'AuthenticationRequired'))
    return oauth
  }

  private space(ref: string | undefined): Space {
    const space = ref ? this.spaces.get(ref) : undefined
    if (!space) throw new Refusal(xrpcError(400, 'SpaceNotFound'))
    return space
  }

  private repo(ref: string | undefined, did: string | undefined): [Space, string, Repo] {
    const space = this.space(ref)
    const repo = did ? space.repos.get(did) : undefined
    if (!did || !repo) throw new Refusal(xrpcError(400, 'RepoNotFound'))
    return [space, did, repo]
  }

  /** The audience of a valid space credential's request. */
  private async credential(request: Request, audience: string): Promise<string> {
    const headers = Object.fromEntries(request.headers)
    const auth = headers['authorization'] ?? ''
    if (!auth.startsWith('Atproto-Space-Credential ')) throw new Refusal(xrpcError(401, 'AuthenticationRequired'))
    if (headers['atproto-space-audience'] !== audience) throw new Refusal(xrpcError(401, 'InvalidToken', 'wrong audience'))
    const { payload } = parseSpaceToken('credential', auth.slice('Atproto-Space-Credential '.length))
    await verifyCredentialSig(headers, payload.cnf!.kid as `did:key:${string}`)
    return audience
  }

  /** A read of `repo`: by its owner with OAuth, or by anyone else with a space credential. */
  private async reader(request: Request, repo: string, oauth: string | undefined): Promise<{ oauth: string } | { audience: string }> {
    if (oauth) return { oauth }
    return { audience: await this.credential(request, repo) }
  }

  private async mac(
    request: Request,
    profile: MacProfile,
    repo: string,
    sign: (params: Parameters<typeof createCommitMacHeaders>[1]) => { headers: Record<string, string> },
  ): Promise<Headers> {
    const asked = parseMacRequest(request.headers.get('accept-signature') ?? undefined, profile)
    if (!asked) return new Headers()
    const sharedSecret = this.tamperMacs ? new Uint8Array(32) : decapsulate(this.keys.get(repo)!, asked.keyShare)
    return new Headers(sign({ ...asked, sharedSecret }).headers)
  }

  private commit(space: Space, repo: string, r: Repo) {
    const ref = [...this.spaces].find(([, s]) => s === space)![0]
    return r.commit.toCommit({ space: ref as SpaceRefString, repo: repo as DidString, rev: r.rev as never })
  }

  private tid(): string {
    const now = BigInt(Date.now()) * 1000n
    this.clock = this.clock >= now ? this.clock + 1n : now
    let n = this.clock << 10n
    let s = ''
    for (let i = 0; i < 13; i++) {
      s = S32[Number(n & 31n)] + s
      n >>= 5n
    }
    return s
  }

  /** Applies a batch atomically, as a PDS does: all of it, or none if any write is refused. */
  private async apply(space: Space, did: string, writes: { $type: string; collection: string; rkey: string; value?: unknown }[]): Promise<void> {
    const repo = space.repos.get(did) ?? { records: new Map(), ops: [], commit: new RepoCommit(), rev: '' }
    const records = new Map(repo.records)
    const ops: Omit<Op, 'rev'>[] = []
    for (const [i, w] of writes.entries()) {
      const path = `${w.collection}/${w.rkey}`
      const prev = records.get(path)
      const action = w.$type.split('#')[1]
      if (action === 'create' && prev) throw new Refusal(xrpcError(400, 'RecordAlreadyExists', `writes/${i}: ${path}`))
      if (action !== 'create' && !prev) throw new Refusal(xrpcError(400, 'RecordNotFound', `writes/${i}: ${path}`))
      if (action === 'delete') {
        records.delete(path)
        ops.push({ collection: w.collection, rkey: w.rkey, cid: null, prev: prev!.cid.toString() })
      } else {
        const value = jsonToLex(w.value as never) as LexMap
        const { cid, bytes } = await serializeRecord(w.collection as `${string}.${string}.${string}`, w.rkey, value)
        records.set(path, { cid, value, bytes })
        ops.push({ collection: w.collection, rkey: w.rkey, cid: cid.toString(), prev: prev?.cid.toString() ?? null })
      }
    }
    const rev = this.tid()
    const commit = RepoCommit.fromRecords([...records].map(([path, r]) => {
      const [collection, rkey] = path.split('/') as [string, string]
      return { collection: collection as `${string}.${string}.${string}`, rkey, cid: r.cid }
    }))
    space.repos.set(did, { records, ops: [...repo.ops, ...ops.map((o) => ({ ...o, rev }))], commit, rev })
    space.writes.set(did, { spaceRev: this.tid(), repoRev: rev })
  }
}
