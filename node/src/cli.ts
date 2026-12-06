#!/usr/bin/env node
/**
 * attodo: to-dos on atproto, in the terminal.
 *
 *   attodo                  the TUI (signs in first if needed)
 *   attodo login <handle>   sign in with an Atmosphere account
 *   attodo logout
 *   attodo sync             sync once and report
 *   attodo list [name]      print a list (today by default) after syncing
 *   attodo add <title> [--when today|evening|tomorrow|anytime|someday|inbox]
 *   attodo --demo           the TUI on an in-memory network, no account needed
 */
import { join } from 'node:path'
import { createElement } from 'react'
import { render } from 'ink'
import type { AccountAgent } from '@atproto/lex-client'
import { SimNetwork } from 'attodo-sync'
import { Controller, type DeviceJson, type ListName, type Spaces, type When } from './app/controller.js'
import { ensurePersonalSpace, joinedSharedSpaces } from './atproto/spaces.js'
import { LexSpaceTransport } from './atproto/transport.js'
import { currentAccount, login, logout, restoreSession, type Account } from './auth/oauth.js'
import { attodoHome } from './config.js'
import { readJson, writeFileAtomic } from './store.js'
import { App, Login } from './tui/App.js'

const LIST_NAMES: ListName[] = ['inbox', 'today', 'evening', 'upcoming', 'anytime', 'someday', 'logbook', 'trash']
const WHENS: When[] = ['inbox', 'today', 'evening', 'tomorrow', 'anytime', 'someday']

function fileStorage(home: string, did: string) {
  const path = join(home, 'devices', `${did.replaceAll(':', '_')}.json`)
  return {
    load: () => readJson<DeviceJson>(path),
    save: (s: DeviceJson) => writeFileAtomic(path, JSON.stringify(s)),
  }
}

async function connect(home: string): Promise<{ controller: Controller; account: Account } | undefined> {
  const account = await currentAccount(home)
  if (!account) return undefined
  const session = await restoreSession(home)
  if (!session) return undefined
  // An OAuth session is an account agent: a DID and an authenticated fetch.
  const agent = session as unknown as AccountAgent
  const discover = async (): Promise<Spaces> => ({ personal: await ensurePersonalSpace(agent), shared: await joinedSharedSpaces(agent) })
  const controller = await Controller.open({ me: session.did, transport: new LexSpaceTransport(agent), discover, storage: fileStorage(home, session.did) })
  return { controller, account }
}

/** Two accounts and a shared list on an in-memory network: the whole app, no account needed. */
async function demo(): Promise<{ controller: Controller; friend: Controller }> {
  const me = 'did:plc:demo'
  const other = 'did:plc:friend'
  const personal = (did: string) => `at:space/${did}/at.todos.personalSpace/self`
  const shared = `at:space/did:plc:group/at.todos.sharedSpace/groceries`
  const net = new SimNetwork()
  for (const did of [me, other]) net.createSpace(personal(did))
  net.createSpace(shared, [me, other], [me, other])
  const open = (did: string) =>
    Controller.open({
      me: did,
      transport: net.client(did),
      discover: async () => ({ personal: personal(did), shared: [shared] }),
      pollMs: did === me ? 5_000 : 0,
    })
  const [controller, friend] = await Promise.all([open(me), open(other)])
  await friend.sync()
  friend.add('Oat milk', 'anytime', shared)
  friend.add('Bread', 'anytime', shared)
  await friend.sync()
  await controller.sync()
  controller.add('Try attodo', 'today')
  controller.add('Read the spec', 'inbox')
  return { controller, friend }
}

async function runTui(home: string, isDemo: boolean): Promise<void> {
  if (isDemo) {
    const { controller, friend } = await demo()
    void controller.start()
    const app = render(createElement(App, { controller, account: 'demo (in-memory network)' }))
    await app.waitUntilExit()
    await friend.close()
    return
  }
  let connected = await connect(home)
  if (!connected) {
    let handle = ''
    const ui = render(
      createElement(Login, {
        onLogin: async (h, print) => {
          handle = h
          await login(h, { home, print })
          ui.unmount()
        },
      }),
    )
    await ui.waitUntilExit()
    if (!handle) return
    connected = await connect(home)
    if (!connected) throw new Error('signed in, but the session could not be restored')
  }
  const { controller, account } = connected
  void controller.start().catch(() => {})
  const app = render(createElement(App, { controller, account: account.handle ?? account.did }))
  await app.waitUntilExit()
}

async function requireConnection(home: string) {
  const c = await connect(home)
  if (!c) {
    console.error('Not signed in. Run: attodo login <handle>')
    process.exit(1)
  }
  return c
}

function printProblems(c: Controller): void {
  for (const [space, p] of c.status.errors) console.error(`${space === 'discover' ? 'finding lists' : c.spaceTitle(space)}: ${p}`)
  for (const r of c.status.rejected) console.error(`not saved: ${r}`)
}

async function main(argv: string[]): Promise<void> {
  const home = attodoHome()
  const [cmd, ...rest] = argv
  switch (cmd) {
    case undefined:
      return runTui(home, false)
    case '--demo':
    case 'demo':
      return runTui(home, true)
    case 'login': {
      const handle = rest[0]
      if (!handle) throw new Error('usage: attodo login <handle>')
      const account = await login(handle, { home })
      console.log(`Signed in as ${account.handle ?? account.did}.`)
      return
    }
    case 'logout':
      await logout(home)
      console.log('Signed out.')
      return
    case 'sync': {
      const { controller } = await requireConnection(home)
      await controller.sync()
      printProblems(controller)
      console.log(`${controller.status.pending} change(s) not yet sent.`)
      await controller.close()
      return
    }
    case 'list': {
      const name = (rest[0] ?? 'today') as ListName
      if (!LIST_NAMES.includes(name)) throw new Error(`lists: ${LIST_NAMES.join(', ')}`)
      const { controller } = await requireConnection(home)
      await controller.sync()
      printProblems(controller)
      for (const r of controller.rows(controller.lists()[name])) {
        const mark = r.state === 'completed' ? '✔' : r.state === 'canceled' ? '✕' : '○'
        const meta = [r.date, r.project, r.spaceTitle && `[${r.spaceTitle}]`].filter(Boolean).join('  ')
        console.log(`${mark} ${r.title}${meta ? `  ${meta}` : ''}`)
      }
      await controller.close()
      return
    }
    case 'add': {
      const i = rest.indexOf('--when')
      const when = (i >= 0 ? rest[i + 1] : 'inbox') as When
      if (!WHENS.includes(when)) throw new Error(`--when: ${WHENS.join(', ')}`)
      const title = rest.filter((_, j) => i < 0 || (j !== i && j !== i + 1)).join(' ').trim()
      if (!title) throw new Error('usage: attodo add <title> [--when today]')
      const { controller } = await requireConnection(home)
      await controller.sync()
      controller.add(title, when)
      await controller.sync()
      printProblems(controller)
      console.log(controller.status.pending ? 'Added; it will be sent on the next sync.' : 'Added.')
      await controller.close()
      return
    }
    case '--help':
    case '-h':
    case 'help':
      console.log(
        [
          'attodo: to-dos on atproto, in the terminal.',
          '',
          '  attodo                  open the app (signs in first if needed)',
          '  attodo login <handle>   sign in with an Atmosphere account',
          '  attodo logout           sign out',
          '  attodo sync             sync once',
          `  attodo list [name]      print a list: ${LIST_NAMES.join(', ')}`,
          `  attodo add <title> [--when ${WHENS.join('|')}]`,
          '  attodo --demo           try it on an in-memory network',
        ].join('\n'),
      )
      return
    default:
      throw new Error(`unknown command ${cmd}; try attodo --help`)
  }
}

main(process.argv.slice(2)).catch((e) => {
  console.error(e instanceof Error ? e.message : String(e))
  process.exit(1)
})
