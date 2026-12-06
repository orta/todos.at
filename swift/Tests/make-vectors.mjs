// Writes AttodoAtprotoTests/Vectors/space.json: key shares, MACs and request
// signatures made by @atproto/space, the reference implementation, for the
// Swift tests to check theirs against. Run from the repository root after
// `yarn install`: node swift/Tests/make-vectors.mjs
import { writeFileSync } from 'node:fs'
import { P256Keypair } from '@atproto/crypto'
import {
  COMMIT_MAC_PROFILE,
  RECORD_MAC_PROFILE,
  createCommitMacHeaders,
  createRecordMacHeaders,
  createSpaceSigHeaders,
  encapsulate,
  formatMacRequest,
  parseMacRequest,
} from '@atproto/space'
import { parseCid } from '@atproto/lex-data'

const hex = (bytes) => Buffer.from(bytes).toString('hex')
const b64 = (bytes) => Buffer.from(bytes).toString('base64').replace(/=+$/, '')

const author = await P256Keypair.create({ exportable: true })
const { keyShare, sharedSecret } = await encapsulate(author.did())

const space = 'at:space/did:plc:group/at.todos.sharedSpace/kitchen'
const repo = 'did:plc:alice'
const commit = { ver: 1, repo, space, rev: '3mwcj3b6uak2f', data: new Uint8Array(32).map((_, i) => i * 7) }
const commitAsk = parseMacRequest(formatMacRequest(COMMIT_MAC_PROFILE, keyShare), COMMIT_MAC_PROFILE)
const commitMac = createCommitMacHeaders(commit, { ...commitAsk, sharedSecret })

const uri = `${space}/${repo}/at.todos.item/3mwcj3b6uak2f`
const cid = 'bafyreie5737gdxlw5i64vzichcalba3z2v5n6icifvx5xytvske7mr3hpm'
const recordAsk = parseMacRequest(formatMacRequest(RECORD_MAC_PROFILE, keyShare), RECORD_MAC_PROFILE)
const recordMac = createRecordMacHeaders(uri, parseCid(cid), { ...recordAsk, sharedSecret })

const credentialKey = await P256Keypair.create()
const signed = await createSpaceSigHeaders({
  authorization: 'Atproto-Space-Credential eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.c2ln',
  audience: repo,
  keypair: credentialKey,
})

const vectors = {
  kem: {
    authorPrivateKey: hex(await author.export()),
    authorDidKey: author.did(),
    keyShare,
    sharedSecret: hex(sharedSecret),
  },
  commitMacRequest: formatMacRequest(COMMIT_MAC_PROFILE, keyShare),
  recordMacRequest: formatMacRequest(RECORD_MAC_PROFILE, keyShare),
  commit: { ...commit, data: { $bytes: b64(commit.data) } },
  commitMacHeaders: commitMac.headers,
  record: { uri, cid },
  recordMacHeaders: recordMac.headers,
  credential: {
    keyDid: credentialKey.did(),
    headers: signed.headers,
  },
}

const out = new URL('./AttodoAtprotoTests/Vectors/space.json', import.meta.url)
writeFileSync(out, JSON.stringify(vectors, null, 2) + '\n')
console.log(`wrote ${out.pathname}`)
