import { Device, type JsonValue, type Write } from 'attodo-sync'
import { describe, expect, it } from 'vitest'
import {
  LexSpaceTransport,
  OAUTH_SCOPE,
  canonicalCid,
  ensurePersonalSpace,
  joinedSharedSpaces,
  personalSpaceRef,
  toTransportError,
} from '../src/index.js'
import { FakeHost, xrpcError } from './host.js'

const plc = (name: string) => `did:plc:${name.padEnd(24, name.at(-1))}`
const alice = plc('alice')
const bob = plc('bob')
const group = plc('group')
const shared = `at:space/${group}/at.todos.sharedSpace/kitchen`
const today = '2026-12-06'
const now = () => Date.now() * 1000
const EARLIEST = '2222222222222' // the smallest TID

async function network(): Promise<FakeHost> {
  const host = await FakeHost.create([alice, bob, group])
  host.createSpace(shared, [alice, bob])
  return host
}

const transport = (host: FakeHost, did: string) => new LexSpaceTransport(host.agent(did), host.fetch)

const item = (rkey: string, value: Record<string, JsonValue>, action: Write['action'] = 'create'): Write =>
  action === 'delete'
    ? { action, path: { collection: 'at.todos.item', rkey } }
    : { action, path: { collection: 'at.todos.item', rkey }, value: { $type: 'at.todos.item', ...value } }

describe('the engine, over the transport', () => {
  it('shares a list', async () => {
    const host = await network()
    const a = new Device(alice, 1, 1n)
    const b = new Device(bob, 2, 2n)
    for (const d of [a, b]) d.addSpace(shared, 'shared')

    const milk = a.addTodo(shared, 'Oat milk', 'anytime', today, now())
    expect((await a.syncSpace(transport(host, alice), shared, now())).flush.written).toBe(1)
    expect(a.pending()).toBe(0)
    const pulled = await b.syncSpace(transport(host, bob), shared, now())
    expect(pulled.pull.failed).toEqual([])
    expect(b.rows(b.spaceList(shared), today).map((r) => r.title)).toEqual(['Oat milk'])

    b.toggleDone(milk, now())
    await b.syncSpace(transport(host, bob), shared, now())
    await a.syncSpace(transport(host, alice), shared, now())
    expect(a.rows(a.lists(today).logbook, today).map((r) => r.title)).toEqual(['Oat milk'])

    // Bob read Alice's repo with a space credential presented to her, and
    // listed the writers with one presented to the space's authority.
    const reads = host.log.filter((l) => l.audience === alice).map((l) => l.nsid)
    expect(reads.length).toBeGreaterThan(0)
    expect(host.log.some((l) => l.nsid === 'com.atproto.space.listWriters' && l.audience === group)).toBe(true)
  })

  it('syncs the personal space, which it finds or makes', async () => {
    const host = await FakeHost.create([alice])
    host.scope = OAUTH_SCOPE
    const space = await ensurePersonalSpace(host.agent(alice))
    expect(space).toBe(personalSpaceRef(alice))
    expect(await ensurePersonalSpace(host.agent(alice))).toBe(space)
    expect(host.log.filter((l) => l.nsid === 'com.atproto.space.createSpace')).toHaveLength(1)

    const phone = new Device(alice, 1, 1n)
    const laptop = new Device(alice, 2, 2n)
    for (const d of [phone, laptop]) d.addSpace(space, 'personal')
    phone.addTodo(space, 'Call mum', 'today', today, now())
    await phone.syncSpace(transport(host, alice), space, now())
    await laptop.syncSpace(transport(host, alice), space, now())
    expect(laptop.rows(laptop.lists(today).today, today).map((r) => r.title)).toEqual(['Call mum'])

    // The user is the personal space's only writer and its host, so every
    // request went with their own session, and none needed a credential.
    expect(host.log.filter((l) => l.oauth !== alice)).toEqual([])
  })

  it('takes losing the race to make the personal space as finding it', async () => {
    const host = await FakeHost.create([alice])
    host.scope = OAUTH_SCOPE
    host.failNext('com.atproto.space.createSpace', xrpcError(400, 'SpaceAlreadyExists'))
    expect(await ensurePersonalSpace(host.agent(alice))).toBe(personalSpaceRef(alice))
  })

  it('finds every shared list, page by page', async () => {
    const host = await FakeHost.create([alice])
    host.scope = OAUTH_SCOPE
    host.spacesPageSize = 2
    for (const key of ['a', 'b', 'c']) host.createSpace(`at:space/${alice}/at.todos.sharedSpace/${key}`)
    host.createSpace(personalSpaceRef(alice))
    expect(await joinedSharedSpaces(host.agent(alice))).toEqual(['a', 'b', 'c'].map((k) => `at:space/${alice}/at.todos.sharedSpace/${k}`))
  })

  it('asks for the scopes of SPEC §3.5', () => {
    expect(OAUTH_SCOPE).toBe(
      'atproto space:at.todos.personalSpace?manage=create space:at.todos.personalSpace space:at.todos.sharedSpace?authority=*',
    )
  })
})

describe('answers, as the engine takes them', () => {
  it('lists writers after the later of since and cursor, skipping kinds it does not know', async () => {
    const host = await network()
    await transport(host, alice).applyWrites(shared, [item('a', { title: 'a' })])
    await transport(host, bob).applyWrites(shared, [item('b', { title: 'b' })])
    const t = transport(host, bob)

    const all = await t.listWriters(shared, undefined, undefined)
    if (!all.ok) throw new Error(JSON.stringify(all.error))
    expect(all.value.entries.map((e) => e.repo)).toEqual([alice, bob])
    const [first] = all.value.entries
    expect(first!.repoRev).toMatch(/^[2-7a-z]{13}$/)
    const later = await t.listWriters(shared, first!.spaceRev, EARLIEST)
    expect(later.ok && later.value.entries.map((e) => e.repo)).toEqual([bob])

    host.failNext(
      'com.atproto.space.listWriters',
      Response.json({
        repos: [
          { $type: 'com.atproto.space.defs#somethingNew', repo: alice },
          { $type: 'com.atproto.space.defs#repoRemoved', repo: bob, spaceRev: '2222222222223' },
        ],
        cursor: '2222222222223',
      }),
    )
    expect(await t.listWriters(shared, undefined, undefined)).toEqual({
      ok: true,
      value: { entries: [{ repo: bob, spaceRev: '2222222222223' }], cursor: '2222222222223' },
    })
  })

  it('gives each op its path, and leaves out what the host sent as null', async () => {
    const host = await network()
    const a = transport(host, alice)
    await a.applyWrites(shared, [item('a', { title: 'one' }), item('b', { title: 'two' })])
    await a.applyWrites(shared, [item('a', { title: 'three' }, 'update'), item('b', {}, 'delete')])

    const page = await transport(host, bob).listRepoOps(shared, alice, EARLIEST, undefined)
    if (!page.ok) throw new Error(JSON.stringify(page.error))
    const [createA, createB, updateA, deleteB] = page.value.ops
    expect(createA).toStrictEqual({ rev: createA!.rev, path: { collection: 'at.todos.item', rkey: 'a' }, cid: createA!.cid })
    expect(createB!.prev).toBeUndefined()
    expect(updateA).toMatchObject({ prev: createA!.cid, value: { $type: 'at.todos.item', title: 'three' } })
    expect(deleteB).toStrictEqual({ rev: deleteB!.rev, path: { collection: 'at.todos.item', rkey: 'b' }, prev: createB!.cid })
    expect(canonicalCid(updateA!.cid!)).toBe(updateA!.cid)
    expect(page.value.commit).toMatchObject({ ver: 1, repo: alice, space: shared, rev: updateA!.rev, data: { $bytes: expect.any(String) } })
  })

  it('reads a record, and nothing for one that is not there', async () => {
    const host = await network()
    await transport(host, alice).applyWrites(shared, [item('a', { title: 'one' })])
    const t = transport(host, bob)
    const found = await t.getRecord(shared, alice, { collection: 'at.todos.item', rkey: 'a' })
    expect(found).toMatchObject({ ok: true, value: { cid: expect.stringMatching(/^bafyrei/), value: { title: 'one' } } })
    expect(await t.getRecord(shared, alice, { collection: 'at.todos.item', rkey: 'nope' })).toEqual({ ok: true, value: undefined })
  })

  it('takes a snapshot whose records match its commit', async () => {
    const host = await network()
    await transport(host, alice).applyWrites(shared, [item('a', { title: 'one' }), item('b', { title: 'two' })])
    const t = transport(host, bob)
    const snapshot = await t.getSnapshot(shared, alice)
    if (!snapshot.ok) throw new Error(JSON.stringify(snapshot.error))
    expect(snapshot.value.records.map((r) => r.path.rkey).sort()).toEqual(['a', 'b'])
    const a = await t.getRecord(shared, alice, { collection: 'at.todos.item', rkey: 'a' })
    expect(snapshot.value.records.find((r) => r.path.rkey === 'a')?.cid).toBe(a.ok && a.value?.cid)
  })

  it("sends values as they are, other apps' fields and bytes included, and passes on the rate limit", async () => {
    const host = await network()
    host.rateLimit = { 'RateLimit-Limit': '5000', 'RateLimit-Remaining': '4999', 'RateLimit-Reset': '1800000000' }
    const a = transport(host, alice)
    const value = { title: 'one', 'com.example.app': { colour: 'teal', icon: { $bytes: 'AAEC' } } }
    expect(await a.applyWrites(shared, [item('a', value)])).toEqual({
      ok: true,
      value: { rateLimit: { limit: 5000, remaining: 4999, resetMs: 1_800_000_000_000 } },
    })
    expect(await transport(host, bob).getRecord(shared, alice, { collection: 'at.todos.item', rkey: 'a' })).toMatchObject({
      ok: true,
      value: { value: { $type: 'at.todos.item', ...value } },
    })
  })
})

describe('errors, sorted for the engine', () => {
  const write = [item('a', { title: 'one' })]

  it('a 429, with Retry-After or RateLimit-Reset', async () => {
    const host = await network()
    const a = transport(host, alice)
    host.failNext('com.atproto.space.applyWrites', xrpcError(429, 'RateLimitExceeded', 'slow down', { 'Retry-After': '7' }))
    expect(await a.applyWrites(shared, write)).toEqual({ ok: false, error: { kind: 'rateLimited', retryAfterMs: 7000 } })

    const reset = String(Math.ceil(Date.now() / 1000) + 30)
    host.failNext('com.atproto.space.applyWrites', xrpcError(429, 'RateLimitExceeded', 'slow down', { 'RateLimit-Reset': reset }))
    const later = await a.applyWrites(shared, write)
    expect(later.ok === false && later.error.kind === 'rateLimited' && later.error.retryAfterMs).toBeGreaterThan(28_000)
  })

  it('a 5xx, and an XRPC error by name', async () => {
    const host = await network()
    const a = transport(host, alice)
    host.failNext('com.atproto.space.applyWrites', xrpcError(503, 'ServiceUnavailable'))
    expect(await a.applyWrites(shared, write)).toMatchObject({ ok: false, error: { kind: 'server', status: 503 } })
    host.failNext('com.atproto.space.applyWrites', xrpcError(400, 'InvalidRecord', 'writes/0/value'))
    expect(await a.applyWrites(shared, write)).toMatchObject({
      ok: false,
      error: { kind: 'xrpc', status: 400, error: 'InvalidRecord', message: 'writes/0/value' },
    })
    expect(await transport(host, plc('carol')).applyWrites(shared, write)).toMatchObject({ ok: false, error: { kind: 'xrpc', status: 403 } })
  })

  it('no response, even when the write went through', async () => {
    const host = await network()
    const a = transport(host, alice)
    host.offline = true
    expect(await a.applyWrites(shared, write)).toMatchObject({ ok: false, error: { kind: 'network' } })
    host.offline = false
    host.failNext('com.atproto.space.applyWrites', 'lose')
    expect(await a.applyWrites(shared, write)).toMatchObject({ ok: false, error: { kind: 'network' } })
    expect(await a.applyWrites(shared, write)).toMatchObject({ ok: false, error: { kind: 'xrpc', error: 'RecordAlreadyExists' } })
  })

  it('a MAC that does not verify, as a server error to try again', async () => {
    const host = await network()
    await transport(host, alice).applyWrites(shared, write)
    host.tamperMacs = true
    const t = transport(host, bob)
    expect(await t.listRepoOps(shared, alice, EARLIEST, undefined)).toMatchObject({ ok: false, error: { kind: 'server', status: 502 } })
    expect(await t.getRecord(shared, alice, { collection: 'at.todos.item', rkey: 'a' })).toMatchObject({
      ok: false,
      error: { kind: 'server', status: 502 },
    })
  })

  it('a space the host does not know', async () => {
    const host = await network()
    const gone = `at:space/${group}/at.todos.sharedSpace/gone`
    expect(await transport(host, bob).listWriters(gone, undefined, undefined)).toMatchObject({
      ok: false,
      error: { kind: 'xrpc', error: 'SpaceNotFound' },
    })
  })

  it('anything else thrown, as a network error', () => {
    expect(toTransportError(new Error('boom'))).toEqual({ kind: 'network', message: 'boom' })
    expect(toTransportError('boom')).toEqual({ kind: 'network', message: 'boom' })
  })
})

describe('canonicalCid', () => {
  it('keeps a CID in its canonical form, and a string that is not one as it is', () => {
    const cid = 'bafyreie5737gdxlw5i64vzichcalba3z2v5n6icifvx5xytvske7mr3hpm'
    expect(canonicalCid(cid)).toBe(cid)
    expect(canonicalCid('not a cid')).toBe('not a cid')
  })
})
