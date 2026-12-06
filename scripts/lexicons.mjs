// Publishes lexicons/ for atproto lexicon resolution (SPEC §3.1): one
// com.atproto.lexicon.schema record per lexicon, keyed by its NSID, in the repo
// of the account that the DNS record _lexicon.todos.at names. Servers fetch the
// space types from there before they grant their OAuth scopes.
//
//   node scripts/lexicons.mjs check                      compares what's published with lexicons/, found as a server finds it
//   node scripts/lexicons.mjs check orta.io              the same, in that account, whatever the DNS record says
//   node scripts/lexicons.mjs publish orta.io --dry-run  lists what it would write
//   node scripts/lexicons.mjs publish orta.io            writes what's new or changed, then checks
//
// publish signs in with an app password, from ATPROTO_APP_PASSWORD or asked for.
// It never deletes: a lexicon gone from lexicons/ stays published, and is listed.
import { resolveTxt } from 'node:dns/promises'
import { readdirSync, readFileSync } from 'node:fs'
import { sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { lexiconDocumentSchema } from '@atproto/lex-document'
import { LexResolver } from '@atproto/lex-resolver'

const SCHEMA = 'com.atproto.lexicon.schema'
const dir = fileURLToPath(new URL('../lexicons/', import.meta.url))

// The lexicons in lexicons/, by NSID: lexicons/at/todos/item.json is at.todos.item.
function local() {
  const docs = new Map()
  for (const file of readdirSync(dir, { recursive: true }).sort()) {
    if (!file.endsWith('.json')) continue
    const doc = JSON.parse(readFileSync(dir + file, 'utf8'))
    const id = file.slice(0, -'.json'.length).split(sep).join('.')
    if (doc.id !== id) throw new Error(`lexicons/${file}: its id is ${doc.id}, not ${id}`)
    const parsed = lexiconDocumentSchema.safeParse(doc)
    if (!parsed.success) throw new Error(`lexicons/${file}: ${parsed.reason}`)
    docs.set(id, doc)
  }
  return docs
}

// The domain whose _lexicon record says where an NSID is published: at.todos.item's is todos.at.
const authority = (nsid) => nsid.split('.').slice(0, -1).reverse().join('.')

async function txtDids(name) {
  try {
    return (await resolveTxt(name))
      .map((chunks) => chunks.join(''))
      .filter((record) => record.startsWith('did='))
      .map((record) => record.slice('did='.length))
  } catch (err) {
    if (err.code === 'ENOTFOUND' || err.code === 'ENODATA') return []
    throw err
  }
}

// A handle or DID, as its DID and PDS.
async function identify(account) {
  const did = account.startsWith('did:') ? account : await handleDid(account)
  const doc = await didDocument(did)
  if (!account.startsWith('did:') && !doc.alsoKnownAs?.includes(`at://${account}`)) {
    throw new Error(`${account} resolves to ${did}, but its DID document doesn't name that handle`)
  }
  const pds = doc.service?.find((s) => s.id === '#atproto_pds' || s.id === `${did}#atproto_pds`)?.serviceEndpoint
  if (!pds) throw new Error(`${did}'s DID document names no PDS`)
  return { did, pds }
}

async function handleDid(handle) {
  const [fromDns] = await txtDids(`_atproto.${handle}`)
  if (fromDns) return fromDns
  const res = await fetch(`https://${handle}/.well-known/atproto-did`).catch(() => undefined)
  const text = res?.ok ? (await res.text()).trim() : ''
  if (/^did:[a-z]+:\S+$/.test(text)) return text
  throw new Error(`couldn't resolve the handle ${handle}`)
}

async function didDocument(did) {
  const url = did.startsWith('did:plc:')
    ? `https://plc.directory/${did}`
    : did.startsWith('did:web:')
      ? `https://${decodeURIComponent(did.slice('did:web:'.length))}/.well-known/did.json`
      : undefined
  if (!url) throw new Error(`can't resolve ${did}: only did:plc and did:web are supported`)
  const res = await fetch(url)
  if (!res.ok) throw new Error(`${url}: ${res.status}`)
  return res.json()
}

async function xrpc(pds, method, { params, body, token, post = body !== undefined } = {}) {
  const url = new URL(`/xrpc/${method}`, pds)
  for (const [key, value] of Object.entries(params ?? {})) if (value !== undefined) url.searchParams.set(key, String(value))
  const headers = {}
  if (token) headers.authorization = `Bearer ${token}`
  if (body !== undefined) headers['content-type'] = 'application/json'
  const res = await fetch(url, { method: post ? 'POST' : 'GET', headers, body: body === undefined ? undefined : JSON.stringify(body) })
  const json = await res.json().catch(() => ({}))
  if (!res.ok) throw new Error(`${method} at ${pds}: ${res.status} ${[json.error, json.message].filter(Boolean).join(': ')}`)
  return json
}

// The account's lexicon records, by NSID.
async function published({ did, pds }) {
  const records = new Map()
  let cursor
  do {
    const page = await xrpc(pds, 'com.atproto.repo.listRecords', { params: { repo: did, collection: SCHEMA, limit: 100, cursor } })
    for (const record of page.records) records.set(record.uri.split('/').pop(), record.value)
    cursor = page.records.length ? page.cursor : undefined
  } while (cursor)
  return records
}

// Whether a record holds this lexicon. Key order doesn't matter, and nor does the record's $type.
function same(record, doc) {
  const sorted = (v) =>
    Array.isArray(v)
      ? v.map(sorted)
      : v && typeof v === 'object'
        ? Object.fromEntries(Object.keys(v).sort().map((key) => [key, sorted(v[key])]))
        : v
  const { $type, ...rest } = record
  return JSON.stringify(sorted(rest)) === JSON.stringify(sorted(doc))
}

const pad = (docs) => Math.max(...[...docs.keys()].map((id) => id.length)) + 2

// Checks the lexicons in one account as a server would fetch them: through the
// account's PDS, with the commit's proof checked and the document validated.
// Returns the number of problems.
async function checkAccount(who, docs) {
  const have = await published(who)
  const resolver = new LexResolver({})
  let problems = 0
  for (const [id, doc] of docs) {
    let status = 'published'
    if (!have.has(id)) status = 'not published'
    else {
      try {
        const { lexicon } = await resolver.fetch(who.did, id, { noCache: true })
        if (!same(lexicon, doc)) status = 'differs from lexicons/'
      } catch (err) {
        status = `can't be read: ${err.cause?.message ?? err.message}`
      }
    }
    if (status !== 'published') problems++
    console.log(`  ${id.padEnd(pad(docs))}${status}`)
  }
  const authorities = new Set([...docs.keys()].map(authority))
  for (const id of have.keys()) {
    if (!docs.has(id) && authorities.has(authority(id))) console.log(`  ${id.padEnd(pad(docs))}published, but not in lexicons/`)
  }
  return problems
}

// Whether _lexicon.<authority> names the DID. Returns the number of problems.
async function checkDns(docs, did) {
  let problems = 0
  for (const name of new Set([...docs.keys()].map((id) => `_lexicon.${authority(id)}`))) {
    const dids = await txtDids(name)
    if (dids.length === 1 && dids[0] === did) {
      console.log(`${name} names ${did}.`)
      continue
    }
    problems++
    const now = dids.length ? `names ${dids.join(' and ')}` : 'has no did= TXT record'
    console.log(`${name} ${now}. Servers will find the lexicons once it has one TXT record: did=${did}`)
  }
  return problems
}

async function check(account) {
  const docs = local()
  let problems = 0
  if (account) {
    const who = await identify(account)
    console.log(`${account === who.did ? who.did : `${account} (${who.did})`}, at ${who.pds}:`)
    problems += await checkAccount(who, docs)
    problems += await checkDns(docs, who.did)
  } else {
    // Each authority's lexicons, wherever its DNS record says they are.
    const byAuthority = Map.groupBy(docs.keys(), authority)
    for (const [domain, ids] of byAuthority) {
      const dids = await txtDids(`_lexicon.${domain}`)
      if (dids.length !== 1) {
        problems += ids.length
        const now = dids.length ? `names ${dids.join(' and ')}, not one DID` : 'has no did= TXT record'
        console.log(`_lexicon.${domain} ${now}, so servers can't find ${ids.join(', ')}. Pass an account to check its records anyway.`)
        continue
      }
      const who = await identify(dids[0])
      console.log(`_lexicon.${domain} names ${who.did}, at ${who.pds}:`)
      problems += await checkAccount(who, new Map(ids.map((id) => [id, docs.get(id)])))
    }
  }
  console.log(problems ? `${problems} to fix.` : 'All published.')
  return problems
}

async function publish(account, dryRun) {
  const docs = local()
  const who = await identify(account)
  const have = await published(who)
  const writes = []
  for (const [id, doc] of docs) {
    const record = have.get(id)
    if (record && same(record, doc)) continue
    const op = record ? 'update' : 'create'
    console.log(`  ${id.padEnd(pad(docs))}${op}`)
    writes.push({ $type: `com.atproto.repo.applyWrites#${op}`, collection: SCHEMA, rkey: id, value: { $type: SCHEMA, ...doc } })
  }
  const where = `${account === who.did ? '' : `${account}, `}${who.did} at ${who.pds}`
  if (!writes.length) {
    console.log(`Every lexicon is already published in ${where}.`)
  } else if (dryRun) {
    console.log(`Would write ${writes.length} record${writes.length === 1 ? '' : 's'} to ${where}.`)
    return 0
  } else {
    const password = process.env.ATPROTO_APP_PASSWORD || (await askHidden(`App password for ${account}: `))
    const session = await xrpc(who.pds, 'com.atproto.server.createSession', { body: { identifier: who.did, password } })
    if (session.did !== who.did) throw new Error(`signed in as ${session.did}, not ${who.did}`)
    try {
      // One commit for all of them, so servers never see half a release.
      await xrpc(who.pds, 'com.atproto.repo.applyWrites', { body: { repo: who.did, writes }, token: session.accessJwt })
    } finally {
      await xrpc(who.pds, 'com.atproto.server.deleteSession', { token: session.refreshJwt, post: true }).catch(() => {})
    }
    console.log(`Wrote ${writes.length} record${writes.length === 1 ? '' : 's'} to ${where}.\n`)
  }
  return check(account)
}

// Reads a line from the terminal without echoing it.
function askHidden(prompt) {
  const { stdin, stdout } = process
  if (!stdin.isTTY) throw new Error('set ATPROTO_APP_PASSWORD, or run this in a terminal to be asked for it')
  stdout.write(prompt)
  stdin.setRawMode(true)
  stdin.setEncoding('utf8')
  stdin.resume()
  return new Promise((resolve, reject) => {
    let value = ''
    const done = () => {
      stdin.off('data', onData)
      stdin.setRawMode(false)
      stdin.pause()
      stdout.write('\n')
    }
    const onData = (chunk) => {
      for (const ch of chunk) {
        if (ch === '\r' || ch === '\n') return done(), resolve(value)
        if (ch === '\u0003' || ch === '\u0004') return done(), reject(new Error('cancelled'))
        if (ch === '\u007f' || ch === '\b') value = value.slice(0, -1)
        else value += ch
      }
    }
    stdin.on('data', onData)
  })
}

const [command, ...rest] = process.argv.slice(2)
const dryRun = rest.includes('--dry-run')
const [account] = rest.filter((arg) => !arg.startsWith('--'))
try {
  if (command === 'check') process.exitCode = (await check(account)) ? 1 : 0
  else if (command === 'publish' && account) process.exitCode = (await publish(account, dryRun)) ? 1 : 0
  else {
    console.error('usage: node scripts/lexicons.mjs check [account]\n       node scripts/lexicons.mjs publish <account> [--dry-run]')
    process.exitCode = 2
  }
} catch (err) {
  console.error(err.message)
  process.exitCode = 1
}
