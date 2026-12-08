// The app controller over the engine's simulated network: two accounts, a
// personal space each and a shared list, through add, complete, schedule,
// trash, sync and a save/restore round trip.
import { SimNetwork, type DeviceJson, type ObjectRef, type Transport } from 'attodo-sync'
import { afterEach, describe, expect, it } from 'vitest'
import { addDays, Controller, isEditFailure, localToday, type ControllerOptions } from '../src/index.js'

const ALICE = 'did:plc:alice'
const BOB = 'did:plc:bob'
const personal = (did: string) => `at:space/${did}/at.todos.personalSpace/self`
const SHARED = `at:space/did:plc:group/at.todos.sharedSpace/kitchen`
const TODAY = '2026-12-06'

const open: Controller[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

function network() {
  const net = new SimNetwork()
  net.createSpace(personal(ALICE))
  net.createSpace(personal(BOB))
  net.createSpace(SHARED, [ALICE, BOB], [ALICE, BOB])
  return net
}

function memory() {
  let saved: DeviceJson | undefined
  return {
    load: async () => (saved ? structuredClone(saved) : undefined),
    save: async (s: DeviceJson) => {
      saved = structuredClone(s)
    },
  }
}

async function controller(net: SimNetwork, did: string, extra: Partial<ControllerOptions> = {}) {
  const c = await Controller.open({
    me: did,
    transport: net.client(did),
    discover: async () => ({ personal: personal(did), shared: [SHARED] }),
    today: () => TODAY,
    pollMs: 0,
    flushDelayMs: 60_000,
    ...extra,
  })
  open.push(c)
  return c
}

const titles = (c: Controller, list: keyof ReturnType<Controller['lists']>) => c.rows(c.lists()[list]).map((r) => r.title)

describe('controller', () => {
  it('makes repeating to-dos when they come due, and sends them', async () => {
    const net = network()
    const a = await controller(net, ALICE)
    await a.sync()
    a.device.create(personal(ALICE), 'at.todos.item', { title: 'bins', repeat: { rule: 'FREQ=WEEKLY', anchor: TODAY } }, Date.now() * 1000)
    await a.sync()
    expect(titles(a, 'today')).toEqual(['bins'])
    expect(a.rows(a.lists().upcoming)).toMatchObject([{ title: 'bins', date: '2026-12-13', repeats: true }])
    expect(a.status.pending).toBe(1)
    await a.sync()
    expect(a.status.pending).toBe(0)
  })

  it('keeps what an edit changed before it was refused', async () => {
    const a = await controller(network(), ALICE)
    await a.sync()
    const milk = a.add('milk', 'today')
    await a.sync()
    const edit = () =>
      a.edit((d, now) => {
        d.setTitle(milk, 'oat milk', now)
        d.set(milk, 'deadline', 'soon', now)
      })
    expect(edit).toThrow(expect.objectContaining({ name: 'EditFailure', code: 'InvalidValue' }))
    expect(titles(a, 'today')).toEqual(['oat milk'])
    expect(a.status.pending).toBe(1)
  })

  it('keeps personal to-dos private and shares shared ones', async () => {
    const net = network()
    const a = await controller(net, ALICE)
    const b = await controller(net, BOB)
    await a.sync()
    await b.sync()
    a.add('milk', 'today')
    a.add('read', 'inbox')
    const eggs = a.add('eggs', 'anytime', SHARED)
    expect(titles(a, 'today')).toEqual(['milk'])
    expect(titles(a, 'inbox')).toEqual(['read'])
    expect(a.status.pending).toBe(3)
    await a.sync()
    expect(a.status.pending).toBe(0)
    expect(a.status.errors.size).toBe(0)
    await b.sync()
    expect(titles(b, 'today')).toEqual([])
    expect(titles(b, 'anytime')).toEqual(['eggs'])
    expect(b.rows(b.lists().anytime)[0]!.spaceTitle).toBe('kitchen')

    b.toggleDone(eggs)
    await b.sync()
    await a.sync()
    // Anytime also holds what is dated today or earlier (§6.4).
    expect(titles(a, 'anytime')).toEqual(['milk'])
    expect(titles(a, 'logbook')).toEqual(['eggs'])
  })

  it('schedules shared to-dos through the plan, for the user only', async () => {
    const net = network()
    const a = await controller(net, ALICE)
    const b = await controller(net, BOB)
    await a.sync()
    await b.sync()
    const ref = a.add('fix tap', 'anytime', SHARED)
    await a.sync()
    await b.sync()
    b.schedule(ref, 'today')
    await b.sync()
    await a.sync()
    expect(titles(b, 'today')).toEqual(['fix tap'])
    expect(titles(a, 'today')).toEqual([])
    expect(titles(a, 'anytime')).toEqual(['fix tap'])
  })

  it('trashes, restores and deletes', async () => {
    const net = network()
    const a = await controller(net, ALICE)
    await a.sync()
    const ref: ObjectRef = a.add('old', 'anytime')
    a.trash(ref)
    expect(titles(a, 'trash')).toEqual(['old'])
    expect(titles(a, 'anytime')).toEqual([])
    a.trash(ref, false)
    expect(titles(a, 'anytime')).toEqual(['old'])
    a.deleteForever(ref)
    expect(titles(a, 'anytime')).toEqual([])
    await a.sync()
    expect(a.status.pending).toBe(0)
  })

  it('picks up where it left off', async () => {
    const net = network()
    const storage = memory()
    const a = await controller(net, ALICE, { storage })
    await a.sync()
    a.add('one', 'today')
    await a.sync()
    a.add('two', 'today')
    await a.close()
    open.splice(open.indexOf(a), 1)

    const again = await controller(net, ALICE, { storage })
    expect(titles(again, 'today').sort()).toEqual(['one', 'two'])
    expect(again.status.pending).toBe(1)
    expect(again.device.clockId).toBe(a.device.clockId)
    await again.sync()
    expect(again.status.pending).toBe(0)

    // A second device of the same account sees both.
    const other = await controller(net, ALICE)
    await other.sync()
    expect(titles(other, 'today').sort()).toEqual(['one', 'two'])
  })

  it('reports a space it cannot reach and carries on', async () => {
    const net = network()
    const a = await controller(net, ALICE)
    await a.sync()
    a.add('x', 'today')
    net.fail(ALICE, { kind: 'network', message: 'offline' })
    await a.sync()
    expect([...a.status.errors.values()].join()).toMatch(/offline/)
    await a.sync()
    expect(a.status.errors.size).toBe(0)
    expect(a.status.pending).toBe(0)
  })

  it('keeps edits made while a write is on its way, and sends them next', async () => {
    const net = network()
    const sim = net.client(ALICE)
    let during: (() => void) | undefined
    // The sim answers at once; this one runs `during` while a write is out,
    // between the flush's prepare and its commit.
    const transport: Transport = {
      listWriters: (...a) => sim.listWriters(...a),
      listRepoOps: (...a) => sim.listRepoOps(...a),
      getRecord: (...a) => sim.getRecord(...a),
      getSnapshot: (...a) => sim.getSnapshot(...a),
      applyWrites: (space, writes) => {
        const f = during
        during = undefined
        f?.()
        return sim.applyWrites(space, writes)
      },
    }
    const a = await controller(net, ALICE, { transport })
    await a.sync()
    const before = a.add('before', 'today')
    let edited = false
    during = () => {
      expect(a.device.syncing).toBe(true)
      a.setTitle(before, 'renamed')
      a.toggleDone(a.add('during', 'today'))
      edited = true
    }
    await a.sync()
    expect(edited).toBe(true)
    expect(titles(a, 'today')).toEqual(['renamed'])
    expect(a.status.pending).toBe(2)
    await a.sync()
    expect(a.status.pending).toBe(0)
    const other = await controller(net, ALICE)
    await other.sync()
    expect(titles(other, 'today')).toEqual(['renamed'])
    expect(titles(other, 'logbook')).toEqual(['during'])
  })

  it('refuses edits the engine refuses', async () => {
    const net = network()
    const a = await controller(net, ALICE)
    expect(() => a.add('too early', 'today')).toThrow(/personal space/)
    await a.sync()
    const ref = a.add('x', 'today')
    a.deleteForever(ref)
    let thrown: unknown
    try {
      a.setTitle(ref, 'y')
    } catch (e) {
      thrown = e
    }
    expect(isEditFailure(thrown) && thrown.code).toBe('Deleted')
  })
})

describe('dates', () => {
  it('moves across months, years and leap days', () => {
    expect(addDays('2026-12-31', 1)).toBe('2027-01-01')
    expect(addDays('2028-03-01', -1)).toBe('2028-02-29')
    expect(addDays('2026-12-06', 0)).toBe('2026-12-06')
    expect(localToday(new Date(2026, 0, 5))).toBe('2026-01-05')
  })
})
