// A device kept in a file, through the controller, and the OAuth client's
// stores.
import { mkdtemp, rm, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { SimNetwork } from 'attodo-sync'
import { afterEach, beforeEach, expect, it } from 'vitest'
import { Controller } from '../../src/index.js'
import { JsonFileStore, currentAccount, fileStorage, restoreSession, writeJson } from '../../src/node/index.js'

const ME = 'did:plc:alice'
const PERSONAL = `at:space/${ME}/at.todos.personalSpace/self`

let home: string
beforeEach(async () => {
  home = await mkdtemp(join(tmpdir(), 'attodo-'))
})
afterEach(() => rm(home, { recursive: true }))

it('keeps a device, readable only by the user', async () => {
  const net = new SimNetwork()
  net.createSpace(PERSONAL)
  const path = join(home, 'devices', 'alice.json')
  const open = () =>
    Controller.open({
      me: ME,
      transport: net.client(ME),
      discover: async () => ({ personal: PERSONAL, shared: [] }),
      storage: fileStorage(path),
      pollMs: 0,
      flushDelayMs: 60_000,
    })
  const before = await open()
  await before.sync()
  const milk = before.add('Milk', 'today')
  let changes = 0
  const stop = before.on('change', () => changes++)
  before.edit((d, now) => d.set(milk, 'deadline', '2026-12-24', now))
  stop()
  before.setTitle(milk, 'Oat milk')
  expect(changes).toBe(1)
  await before.close()
  expect((await stat(path)).mode & 0o777).toBe(0o600)

  const after = await open()
  expect(after.device.clockId).toBe(before.device.clockId)
  expect(after.rows(after.lists().today)).toMatchObject([{ title: 'Oat milk', deadline: '2026-12-24' }])
  expect(after.status.pending).toBe(1)
  await after.close()
})

it('loses no write to a store', async () => {
  const store = new JsonFileStore<number>(join(home, 'store.json'))
  await Promise.all([store.set('a', 1), store.set('b', 2), store.del('a'), store.set('c', 3)])
  expect([await store.get('a'), await store.get('b'), await store.get('c')]).toEqual([undefined, 2, 3])
})

it('has no account before signing in, or after signing out', async () => {
  expect(await currentAccount(home)).toBeUndefined()
  await writeJson(join(home, 'account.json'), null) // as `logout` leaves it
  expect(await currentAccount(home)).toBeUndefined()
  expect(await restoreSession(home)).toBeUndefined()
})
