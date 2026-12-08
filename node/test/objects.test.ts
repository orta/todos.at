// The engine's calls for any object, for plans, repeats, order, moves and
// shared lists, through the WebAssembly build.
import { Device, SimNetwork, type EditFailure, type ObjectRef } from 'attodo-sync'
import { describe, expect, it } from 'vitest'

const ALICE = 'did:plc:alice'
const BOB = 'did:plc:bob'
const PERSONAL = `at:space/${ALICE}/at.todos.personalSpace/self`
const SHARED = 'at:space/did:plc:group/at.todos.sharedSpace/kitchen'
const TODAY = '2026-12-07'
const EFFORT = 'com.example.planner.effort'

let now = Date.parse('2026-12-07T09:00:00Z') * 1000
const tick = () => (now += 1_000_000)

function alice() {
  const d = new Device(ALICE, 1, 1n)
  d.addSpace(PERSONAL, 'personal')
  d.addSpace(SHARED, 'shared')
  return d
}

function thrown(f: () => unknown): Error {
  try {
    f()
  } catch (e) {
    return e as Error
  }
  throw new Error('nothing was thrown')
}
const code = (f: () => unknown) => (thrown(f) as EditFailure).code

describe('objects', () => {
  it('creates, reads, sets and clears', () => {
    const d = alice()
    const work = d.create(PERSONAL, 'at.todos.area', { title: 'Work' }, tick())
    const ship = d.create(
      PERSONAL,
      'at.todos.item',
      { title: 'Ship v2', deadline: TODAY, notes: undefined, placement: { area: work.id }, ext: { [EFFORT]: { points: 3 } } },
      tick(),
    )
    expect(d.object(ship)).toEqual({
      object: ship,
      createdAt: expect.stringMatching(/^2026-12-07T09:00:/),
      fields: { title: 'Ship v2', deadline: TODAY, placement: { area: work.id }, ext: { [EFFORT]: { points: 3 } } },
      place: { area: work.id },
      trashed: false,
      active: true,
    })
    // The views read what was set: a deadline puts it in Today.
    expect(d.rows(d.lists(TODAY).today, TODAY).map((r) => r.title)).toEqual(['Ship v2'])

    d.set(ship, 'deadline', undefined, tick())
    d.set(ship, `ext:${EFFORT}`, { points: 5 }, tick())
    expect(d.object(ship)!.fields).toEqual({ title: 'Ship v2', placement: { area: work.id }, ext: { [EFFORT]: { points: 5 } } })
    expect(d.lists(TODAY).today).toEqual([])
    d.set(ship, `ext:${EFFORT}`, null, tick())
    expect(d.object(ship)!.fields.ext).toBeUndefined()

    d.deleteForever(ship, tick())
    expect(d.object(ship)).toBeUndefined()
    expect(d.objects(PERSONAL, 'at.todos.item')).toEqual([])
  })

  it('lists a collection in position order, unplaced ones last', () => {
    const d = alice()
    for (const [title, position] of [['Later'], ['Second', 'a1'], ['First', 'a0']] as const) {
      d.create(PERSONAL, 'at.todos.area', { title, placement: position && { position } }, tick())
    }
    expect(d.objects(PERSONAL, 'at.todos.area').map((o) => o.fields.title)).toEqual(['First', 'Second', 'Later'])
    expect(d.objects(SHARED, 'at.todos.area')).toEqual([])
  })

  it('takes an id, so that importing again changes nothing but the fields', () => {
    const d = alice()
    const first = d.create(PERSONAL, 'at.todos.item', { title: 'Milk' }, tick(), 'import-1')
    expect(first.id).toBe('import-1')
    d.create(PERSONAL, 'at.todos.item', { title: 'Oat milk' }, tick(), 'import-1')
    expect(d.objects(PERSONAL, 'at.todos.item').map((o) => o.fields.title)).toEqual(['Oat milk'])
    expect(code(() => d.create(PERSONAL, 'at.todos.item', { title: 'x' }, tick(), 'not a key'))).toBe('InvalidRecordKey')
  })

  it('refuses what no app should write', () => {
    const d = alice()
    const o = d.create(PERSONAL, 'at.todos.item', { title: 'x' }, tick())
    expect(code(() => d.set(o, 'deadline', 'tomorrow', tick()))).toBe('InvalidValue')
    expect(code(() => d.set(o, 'ext:effort', 3, tick()))).toBe('InvalidValue')
    // Mistakes in the call itself: a typo, a fraction, a record with rules of its own.
    expect(thrown(() => d.set(o, 'deadlin', TODAY, tick()))).toBeInstanceOf(TypeError)
    expect(thrown(() => d.set(o, `ext:${EFFORT}`, 2.5, tick()))).toBeInstanceOf(TypeError)
    expect(thrown(() => d.set({ space: SHARED, collection: 'at.todos.join', id: 'self' }, `ext:${EFFORT}`, 1, tick()))).toBeInstanceOf(TypeError)
    expect(d.object(o)!.fields).toEqual({ title: 'x' })
  })
})

describe('plans', () => {
  it("keeps the user's own layer on their devices, and away from other members", async () => {
    const net = new SimNetwork()
    net.createSpace(PERSONAL)
    net.createSpace(SHARED, [ALICE, BOB], [ALICE, BOB])
    const sync = async (d: Device, did: string, ...spaces: string[]) => {
      for (const s of spaces) await d.syncSpace(net.client(did), s, tick())
    }
    const a = alice()
    const eggs = a.create(SHARED, 'at.todos.item', { title: 'Eggs', ext: { 'com.example.shop.aisle': 4 } }, tick())
    expect(a.plan(eggs)).toEqual({})
    a.setPlan(eggs, `ext:${EFFORT}`, { points: 1 }, tick())
    a.setPlan(eggs, 'reminder', { time: '17:30' }, tick())
    a.setPlan({ space: SHARED }, 'include', 'assigned', tick())
    await sync(a, ALICE, PERSONAL, SHARED)

    // Alice's other device has the plan, after a save and a load too.
    const phone = new Device(ALICE, 2, 2n)
    phone.addSpace(PERSONAL, 'personal')
    phone.addSpace(SHARED, 'shared')
    await sync(phone, ALICE, PERSONAL, SHARED)
    const again = Device.fromJson(phone.toJson())
    expect(again.plan(eggs)).toEqual({ reminder: { time: '17:30' }, ext: { [EFFORT]: { points: 1 } } })
    expect(again.plan({ space: SHARED })).toEqual({ include: 'assigned' })

    // Bob has the to-do and its shared extension, and no plan.
    const b = new Device(BOB, 3, 3n)
    b.addSpace(SHARED, 'shared')
    await sync(b, BOB, SHARED)
    expect(b.object(eggs)!.fields).toEqual({ title: 'Eggs', ext: { 'com.example.shop.aisle': 4 } })
    expect(b.plan(eggs)).toEqual({})

    // Clearing every register is the same as having no plan (§4.9).
    again.setPlan(eggs, `ext:${EFFORT}`, undefined, tick())
    expect(again.plan(eggs)).toEqual({ reminder: { time: '17:30' } })
    again.clearPlan(eggs, tick())
    expect(again.plan(eggs)).toEqual({})
  })

  it('holds extensions for personal to-dos, but not their schedule', () => {
    const d = alice()
    const o = d.addTodo(PERSONAL, 'Read', 'inbox', TODAY, tick())
    d.setPlan(o, `ext:${EFFORT}`, { points: 2 }, tick())
    expect(d.plan(o)).toEqual({ ext: { [EFFORT]: { points: 2 } } })
    expect(code(() => d.setPlan(o, 'schedule', { start: 'anytime' }, tick()))).toBe('PersonalSchedule')
    expect(thrown(() => d.setPlan(o, 'deadline', TODAY, tick()))).toBeInstanceOf(TypeError)
  })
})

describe('projects, order and moves', () => {
  it('closes a project with its to-dos, reorders, and moves it to a shared list', async () => {
    const net = new SimNetwork()
    net.createSpace(PERSONAL)
    net.createSpace(SHARED, [ALICE, BOB], [ALICE, BOB])
    const d = alice()
    const quick = d.create(PERSONAL, 'at.todos.tag', { title: 'quick' }, tick())
    const trip = d.create(PERSONAL, 'at.todos.project', { title: 'Trip' }, tick())
    const [pack, book] = ['Pack', 'Book'].map((title) =>
      d.create(PERSONAL, 'at.todos.item', { title, tags: [quick.id], deadline: TODAY, placement: { project: trip.id } }, tick()),
    ) as [ObjectRef, ObjectRef]
    d.create(PERSONAL, 'at.todos.checklistItem', { title: 'Socks', placement: { item: pack.id } }, tick())
    expect(d.checklist(pack).map((o) => o.fields.title)).toEqual(['Socks'])
    const row = (o: ObjectRef) => d.rows([{ object: o }], TODAY)[0]!
    expect(row(pack)).toMatchObject({ project: 'Trip', tags: ['quick'], assignees: [], repeats: false })

    d.reorder([book, pack], tick())
    expect(d.objects(PERSONAL, 'at.todos.item').map((o) => o.fields.title)).toEqual(['Book', 'Pack'])
    d.reorderToday([pack, book], TODAY, tick())
    expect(d.rows(d.lists(TODAY).today, TODAY).map((r) => r.title)).toEqual(['Pack', 'Book'])
    expect(d.positionBetween('a0', 'a1')).toBe('a0V')
    expect(d.positionBetween()).toBe('a0')

    d.setState(trip, 'completed', tick())
    expect(row(pack).state).toBe('completed')

    const moved = d.moveToSpace(trip, SHARED, tick())
    expect(d.object(trip)).toBeUndefined()
    expect(d.movedTo(trip)).toEqual(moved)
    expect(d.movedTo(moved)).toBeUndefined()
    const there = { ...pack, space: SHARED }
    expect(row(there).tags).toEqual(['quick'])
    expect(d.object(there)!.fields.tags).toBeUndefined()
    for (const s of [SHARED, PERSONAL]) await d.syncSpace(net.client(ALICE), s, tick())
    expect(d.pending()).toBe(0)
  })

  it('hides what is in something deleted', () => {
    const d = alice()
    const trip = d.create(PERSONAL, 'at.todos.project', { title: 'Trip' }, tick())
    const pack = d.create(PERSONAL, 'at.todos.item', { title: 'Pack', placement: { project: trip.id } }, tick())
    d.deleteForever(trip, tick())
    expect(d.object(pack)).toBeUndefined()
    expect(d.objects(PERSONAL, 'at.todos.item')).toEqual([])
  })
})

describe('repeats', () => {
  it("makes what's due, and lists what's next", () => {
    const d = alice()
    const bins = d.create(PERSONAL, 'at.todos.item', { title: 'Bins', repeat: { rule: 'FREQ=WEEKLY', anchor: TODAY } }, tick())
    expect(d.materializeRepeats(TODAY, tick()).map((o) => o.id)).toEqual([`${bins.id}-20261207`])
    expect(d.materializeRepeats(TODAY, tick())).toEqual([])
    expect(d.lists(TODAY).upcoming).toEqual([{ object: bins, date: '2026-12-14' }])
    expect(d.occurrences(bins, TODAY, 2)).toEqual(['2026-12-14', '2026-12-21'])
    expect(code(() => d.toggleDone(bins, tick()))).toBe('Template')
    expect(code(() => d.set(bins, 'repeat', { rule: 'weekly', anchor: TODAY }, tick()))).toBe('InvalidValue')
  })

  it("counts from the user's local date after completion", () => {
    const d = alice()
    const repeat = { rule: 'FREQ=DAILY', anchor: TODAY, mode: 'afterCompletion' }
    const water = d.create(PERSONAL, 'at.todos.item', { title: 'Water', repeat }, tick())
    const [first] = d.materializeRepeats(TODAY, tick())
    d.toggleDone(first!, Date.parse('2026-12-07T12:00:00Z') * 1000)
    expect(d.occurrences(water, TODAY, 2, 0)).toEqual(['2026-12-08'])
    expect(d.occurrences(water, TODAY, 2, 13 * 60)).toEqual(['2026-12-09'])
    expect(d.lists(TODAY, 13 * 60).upcoming).toEqual([{ object: water, date: '2026-12-09' }])
  })
})

describe('shared lists', () => {
  it('joins, keeps a departing member, leaves and forgets', async () => {
    const net = new SimNetwork()
    net.createSpace(SHARED, [ALICE, BOB], [ALICE, BOB])
    const a = alice()
    const b = new Device(BOB, 3, 3n)
    b.addSpace(SHARED, 'shared')
    b.addTodo(SHARED, 'Eggs', 'anytime', TODAY, tick())
    await b.syncSpace(net.client(BOB), SHARED, tick())

    const info = () => a.spaces().find((s) => s.space === SHARED)
    expect(info()).toMatchObject({ joined: false, unlisted: false, readOnly: false })
    a.joinList(SHARED, tick())
    expect(info()!.joined).toBe(true)
    expect(code(() => a.removeSpace(SHARED))).toBe('Unsent')
    const syncing = a.syncSpace(net.client(ALICE), SHARED, tick())
    expect(thrown(() => a.removeSpace(SHARED, true)).message).toMatch(/already running/)
    await syncing
    expect(a.adoptNow(SHARED, BOB)).toBe(1)
    expect(a.adoptNow(SHARED, BOB)).toBe(0)
    a.leaveList(SHARED)
    await a.syncSpace(net.client(ALICE), SHARED, tick())
    a.removeSpace(SHARED)
    expect(info()).toBeUndefined()
  })

  it('keeps refused writes until they are dismissed', async () => {
    const net = new SimNetwork()
    net.createSpace(PERSONAL)
    const d = alice()
    d.addTodo(PERSONAL, 'Milk', 'inbox', TODAY, tick())
    net.fail(ALICE, { kind: 'xrpc', status: 400, error: 'InvalidRecord', message: 'no' }, 2)
    const report = await d.syncSpace(net.client(ALICE), PERSONAL, tick())
    expect(report.flush.rejected).toMatchObject([{ title: 'Milk' }])
    expect(d.rejected(PERSONAL)).toEqual(report.flush.rejected)
    d.dismissRejected(PERSONAL, report.flush.rejected[0]!.path)
    expect(d.rejected(PERSONAL)).toEqual([])
    d.dismissRejected(PERSONAL)
  })
})
