// The TUI driven by keystrokes through a fake terminal, over the simulated
// network: what it draws, and what the keys do to the to-dos.
import { EventEmitter } from 'node:events'
import { render } from 'ink'
import { afterEach, describe, expect, it } from 'vitest'
import { SimNetwork } from 'attodo-sync'
import { Controller } from '../src/app/controller.js'
import { App } from '../src/tui/App.js'

const ME = 'did:plc:me'
const FRIEND = 'did:plc:friend'
const personal = (did: string) => `at:space/${did}/at.todos.personalSpace/self`
const SHARED = 'at:space/did:plc:group/at.todos.sharedSpace/groceries'
const TODAY = '2026-12-06'

class FakeStdout extends EventEmitter {
  columns = 100
  rows = 30
  isTTY = true
  frames: string[] = []
  write(s: string) {
    this.frames.push(s)
    return true
  }
  get last(): string {
    // eslint-disable-next-line no-control-regex
    return (this.frames.at(-1) ?? '').replace(/\x1b\[[0-9;?]*[A-Za-z]/g, '')
  }
}

class FakeStdin extends EventEmitter {
  isTTY = true
  data: string[] = []
  setRawMode() {}
  setEncoding() {}
  ref() {}
  unref() {}
  resume() {}
  pause() {}
  read() {
    return this.data.shift() ?? null
  }
  press(s: string) {
    this.data.push(s)
    this.emit('readable')
  }
}

const tick = () => new Promise((r) => setTimeout(r, 30))

const cleanups: (() => Promise<void> | void)[] = []
afterEach(async () => {
  for (const f of cleanups.splice(0).reverse()) await f()
})

async function setup() {
  const net = new SimNetwork()
  for (const did of [ME, FRIEND]) net.createSpace(personal(did))
  net.createSpace(SHARED, [ME, FRIEND], [ME, FRIEND])
  const open = (did: string) =>
    Controller.open({
      me: did,
      transport: net.client(did),
      discover: async () => ({ personal: personal(did), shared: [SHARED] }),
      today: () => TODAY,
      pollMs: 0,
      flushDelayMs: 60_000,
    })
  const [c, friend] = await Promise.all([open(ME), open(FRIEND)])
  cleanups.push(() => c.close(), () => friend.close())
  await friend.sync()
  friend.add('Oat milk', 'anytime', SHARED)
  await friend.sync()
  await c.sync()
  c.add('Try attodo', 'today')
  const stdout = new FakeStdout()
  const stdin = new FakeStdin()
  const app = render(<App controller={c} account="me.test" />, {
    stdout: stdout as unknown as NodeJS.WriteStream,
    stdin: stdin as unknown as NodeJS.ReadStream,
    debug: true,
    exitOnCtrlC: false,
    patchConsole: false,
  })
  cleanups.push(() => app.unmount())
  await tick()
  return { c, friend, stdout, stdin }
}

describe('tui', () => {
  it('shows Today, and the shared list from the sidebar', async () => {
    const { stdout, stdin } = await setup()
    expect(stdout.last).toContain('Today')
    expect(stdout.last).toContain('Try attodo')
    expect(stdout.last).toContain('groceries')
    // From Today over to the shared list, after the built-in lists.
    for (let i = 0; i < 6; i++) stdin.press('l')
    await tick()
    expect(stdout.last).toContain('Oat milk')
  })

  it('adds, completes and edits with keys', async () => {
    const { c, stdout, stdin } = await setup()
    stdin.press('n')
    await tick()
    expect(stdout.last).toContain('New to-do in Today')
    stdin.press('Buy stamps')
    await tick()
    stdin.press('\r')
    await tick()
    expect(c.rows(c.lists().today).map((r) => r.title).sort()).toEqual(['Buy stamps', 'Try attodo'])

    stdin.press('j')
    await tick()
    const selected = stdout.last.split('\n').find((l) => l.includes('›'))!
    const title = selected.includes('Buy stamps') ? 'Buy stamps' : 'Try attodo'
    stdin.press(' ')
    await tick()
    expect(c.rows(c.lists().logbook).map((r) => r.title)).toEqual([title])

    stdin.press('e')
    await tick()
    expect(stdout.last).toContain('Title:')
  })

  it('trashes, then deletes for good after asking', async () => {
    const { c, stdin } = await setup()
    stdin.press('d')
    await tick()
    expect(c.rows(c.lists().trash).map((r) => r.title)).toEqual(['Try attodo'])
    // To the Trash (Today → Upcoming → Anytime → Someday → Logbook → Trash).
    for (let i = 0; i < 5; i++) stdin.press('l')
    await tick()
    stdin.press('d')
    await tick()
    stdin.press('y')
    await tick()
    expect(c.rows(c.lists().trash)).toEqual([])
    await c.sync()
    expect(c.status.pending).toBe(0)
  })
})
