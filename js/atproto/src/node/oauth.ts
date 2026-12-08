import { createServer, type Server } from 'node:http'
import { join } from 'node:path'
import { spawn } from 'node:child_process'
import {
  NodeOAuthClient,
  buildAtprotoLoopbackClientMetadata,
  type NodeSavedSession,
  type NodeSavedState,
} from '@atproto/oauth-client-node'
import type { AccountAgent } from '@atproto/lex-client'
import { OAUTH_SCOPE } from '../spaces.js'
import { JsonFileStore, readJson, writeJson } from './files.js'

/**
 * Login with an atproto account through OAuth, as a loopback client
 * (RFC 8252): no client metadata to host, and the redirect goes to a server
 * this process runs on 127.0.0.1 for the length of the login. `home` is the
 * folder the account, its session and its keys are kept in.
 */

const CALLBACK_PATH = '/callback'

/** The registered redirect is port-less; loopback redirects may use any port. */
const clientMetadata = buildAtprotoLoopbackClientMetadata({
  scope: OAUTH_SCOPE,
  redirect_uris: [`http://127.0.0.1${CALLBACK_PATH}`],
})

export type Account = { did: string; handle?: string }

function accountPath(home: string) {
  return join(home, 'account.json')
}

export function oauthClient(home: string): NodeOAuthClient {
  return new NodeOAuthClient({
    clientMetadata,
    stateStore: new JsonFileStore<NodeSavedState>(join(home, 'oauth-state.json')),
    sessionStore: new JsonFileStore<NodeSavedSession>(join(home, 'oauth-sessions.json')),
  })
}

function openBrowser(url: string) {
  const cmd = process.platform === 'darwin' ? 'open' : process.platform === 'win32' ? 'explorer' : 'xdg-open'
  try {
    const child = spawn(cmd, [url], { stdio: 'ignore', detached: true })
    child.on('error', () => {})
    child.unref()
  } catch {
    // `onUrl` has the URL too.
  }
}

function listen(server: Server): Promise<number> {
  return new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address()
      if (addr && typeof addr === 'object') resolve(addr.port)
      else reject(new Error('no port'))
    })
  })
}

/**
 * Signs in `handle` (or a PDS URL): opens the authorization page in a
 * browser, waits for the redirect, and saves the session. `onUrl` gets the
 * page's address, to show in case no browser opens. With `open: false` none
 * is opened.
 */
export async function login(
  handle: string,
  opts: { home: string; onUrl?: (url: URL) => void; signal?: AbortSignal; open?: boolean },
): Promise<Account> {
  const { home } = opts
  const client = oauthClient(home)

  let resolveParams!: (p: URLSearchParams) => void
  let rejectParams!: (e: unknown) => void
  const params = new Promise<URLSearchParams>((res, rej) => {
    resolveParams = res
    rejectParams = rej
  })
  const server = createServer((req, res) => {
    const url = new URL(req.url ?? '/', 'http://127.0.0.1')
    if (url.pathname !== CALLBACK_PATH) {
      res.writeHead(404).end()
      return
    }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
    res.end('<!doctype html><title>Signed in</title><p>Signed in. You can close this tab and go back to the app.</p>')
    resolveParams(url.searchParams)
  })
  const port = await listen(server)
  const redirect_uri = `http://127.0.0.1:${port}${CALLBACK_PATH}` as const
  opts.signal?.addEventListener('abort', () => rejectParams(opts.signal?.reason ?? new Error('aborted')))
  try {
    const url = await client.authorize(handle, { scope: OAUTH_SCOPE, redirect_uri, signal: opts.signal })
    opts.onUrl?.(url)
    if (opts.open !== false) openBrowser(url.toString())
    const { session } = await client.callback(await params, { redirect_uri })
    const account: Account = { did: session.did, handle: handle.startsWith('http') ? undefined : handle }
    await writeJson(accountPath(home), account)
    return account
  } finally {
    server.close()
  }
}

/** The account that signed in last, if it hasn't signed out. */
export async function currentAccount(home: string): Promise<Account | undefined> {
  return (await readJson<Account | null>(accountPath(home))) ?? undefined
}

/** The saved session for the current account, refreshed if needed. */
export async function restoreSession(home: string): Promise<AccountAgent | undefined> {
  const account = await currentAccount(home)
  if (!account) return undefined
  // An OAuth session is an account agent: a DID and an authenticated fetch.
  return (await oauthClient(home).restore(account.did)) as unknown as AccountAgent
}

export async function logout(home: string): Promise<void> {
  const account = await currentAccount(home)
  if (!account) return
  try {
    const session = await oauthClient(home).restore(account.did, false)
    await session.signOut()
  } catch {
    // Already gone or unreachable: forget it locally anyway.
  }
  await writeJson(accountPath(home), null)
}
