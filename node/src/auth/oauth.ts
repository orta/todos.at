import { createServer, type Server } from 'node:http'
import { join } from 'node:path'
import { spawn } from 'node:child_process'
import {
  NodeOAuthClient,
  buildAtprotoLoopbackClientMetadata,
  type NodeSavedSession,
  type NodeSavedState,
  type OAuthSession,
} from '@atproto/oauth-client-node'
import { OAUTH_SCOPE } from 'attodo-atproto'
import { attodoHome } from '../config.js'
import { JsonFileStore, readJson, writeJson } from '../store.js'

/**
 * Login with an atproto account through OAuth, as a loopback client
 * (RFC 8252): no client metadata to host, and the redirect goes to a server
 * this process runs on 127.0.0.1 for the length of the login.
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

export function oauthClient(home = attodoHome()): NodeOAuthClient {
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
    // The URL is printed too.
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
 * browser, waits for the redirect, and saves the session.
 */
export async function login(
  handle: string,
  opts: { home?: string; print?: (line: string) => void; signal?: AbortSignal; open?: boolean } = {},
): Promise<Account> {
  const home = opts.home ?? attodoHome()
  const print = opts.print ?? ((l: string) => console.log(l))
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
    res.end('<!doctype html><title>attodo</title><p>Signed in. You can close this tab and go back to the terminal.</p>')
    resolveParams(url.searchParams)
  })
  const port = await listen(server)
  const redirect_uri = `http://127.0.0.1:${port}${CALLBACK_PATH}` as const
  opts.signal?.addEventListener('abort', () => rejectParams(opts.signal?.reason ?? new Error('aborted')))
  try {
    const url = await client.authorize(handle, { scope: OAUTH_SCOPE, redirect_uri, signal: opts.signal })
    print(`Opening ${url.origin} to sign in. If no browser opens, visit:\n\n  ${url}\n`)
    if (opts.open !== false) openBrowser(url.toString())
    const { session } = await client.callback(await params, { redirect_uri })
    const account: Account = { did: session.did, handle: handle.startsWith('http') ? undefined : handle }
    await writeJson(accountPath(home), account)
    return account
  } finally {
    server.close()
  }
}

export async function currentAccount(home = attodoHome()): Promise<Account | undefined> {
  return readJson<Account>(accountPath(home))
}

/** The saved session for the current account, refreshed if needed. */
export async function restoreSession(home = attodoHome()): Promise<OAuthSession | undefined> {
  const account = await currentAccount(home)
  if (!account) return undefined
  return oauthClient(home).restore(account.did)
}

export async function logout(home = attodoHome()): Promise<void> {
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
