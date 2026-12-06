// Generates reference vectors from the official @atproto JS libraries, so the
// Rust (and TS) attodo engines can be checked against atproto itself.
import { LtHash, RepoCommit } from '@atproto/space'
import { cidForLex, encode } from '@atproto/lex-cbor'
import { jsonToLex, lexStringify } from '@atproto/lex-json'
import { isDatetimeString, isValidTid, isValidRecordKey, isValidNsid, isValidDid } from '@atproto/syntax'
import { TID } from '@atproto/common'
import { writeFileSync } from 'node:fs'

const hex = (u8) => Buffer.from(u8).toString('hex')

// ---------------------------------------------------------------- LtHash
const lthash = []
const sets = [
  [],
  ['a'],
  ['one', 'two'],
  ['two', 'one'],
  ['a', 'a'],
  ['at.todos.item/3mfa2xyzabc22/bafyreie5737gdxlw5i64vzichcalba3z2v5n6icifvx5xytvske7mr3hpm'],
  ['ünïcødé ✓', '', 'x'.repeat(1000)],
]
for (const s of sets) {
  const h = new LtHash()
  for (const e of s) h.add(e)
  lthash.push({ add: s, state: hex(h.state()), digest: hex(h.digest()) })
}
// add then remove
{
  const h = new LtHash().add('a').add('b').add('c').remove('b')
  lthash.push({ add: ['a', 'b', 'c'], remove: ['b'], state: hex(h.state()), digest: hex(h.digest()) })
}

// ---------------------------------------------------------------- CIDs
const values = [
  { $type: 'at.todos.item', clock: {} },
  {
    $type: 'at.todos.item',
    createdAt: '2026-12-05T10:00:00.000Z',
    title: 'Ship v2',
    notes: 'line 1\nline 2 — ünïcødé ✓ 👍🏽',
    status: { state: 'open' },
    schedule: { start: 'anytime', date: '2026-12-06', evening: true },
    tags: ['3mfa2xyzabc22', 'abc'],
    assignees: [],
    trashed: false,
    ext: { 'com.example.timer.estimate': { minutes: 90 } },
    clock: { title: '3mfa2xyzabc22', status: '3mfa2xyzabc23', ext: { 'com.example.timer.estimate': '3mfa2xyzabc24' } },
  },
  { a: 1, b: -1, c: 0, d: 23, e: 24, f: 255, g: 256, h: 65535, i: 65536, j: 4294967295, k: 4294967296, l: Number.MAX_SAFE_INTEGER, m: -Number.MAX_SAFE_INTEGER, n: -24, o: -25, p: -256, q: -257 },
  { nested: [[[]], {}, null, true, false, ''], aa: 'x', b: 'y', 'é': 'z', '': 'empty', B: 'upper' },
  { bytes: { $bytes: 'SGVsbG8sIHdvcmxkIQ' }, link: { $link: 'bafyreie5737gdxlw5i64vzichcalba3z2v5n6icifvx5xytvske7mr3hpm' } },
  { long: 'x'.repeat(300), arr: Array.from({ length: 30 }, (_, i) => i) },
  { $type: 'at.todos.plan', subject: { space: 'at:space/did:plc:abc/at.todos.sharedSpace/3mfa2xyzabc22', collection: 'at.todos.item', id: '3mfa2xyzabc22' }, clock: { reminder: '3mfa2xyzabc22' }, reminder: { time: '09:30' } },
]
const cids = []
for (const v of values) {
  const lex = jsonToLex(v)
  cids.push({ value: v, cbor: hex(encode(lex)), cid: (await cidForLex(lex)).toString() })
}

// ---------------------------------------------------------------- JSON text
// The size of a value in an XRPC JSON body, as lex-client writes it
// (`lexStringify`): engines size `applyWrites` batches by it (§8.6).
const jsonProbes = [
  ...values,
  { s: 'quote " backslash \\ slash /' },
  { s: 'controls \u0000 \u0001 \b \f \n \r \t \u001f \u007f' },
  { s: 'separators \u2028 \u2029 and bidi \u202e' },
  { s: 'astral 𝄞 👩‍👩‍👧‍👦 🇳🇿 and BMP é ☃' },
  { 'key with "quotes"': ['\\', '\u0000'], 'é': { '': '' } },
]
const jsonText = jsonProbes.map((v) => ({ value: v, bytes: Buffer.byteLength(lexStringify(jsonToLex(v))) }))

// ---------------------------------------------------------------- TIDs
const tids = []
for (const [ts, clk] of [
  [2 ** 50, 0], [2 ** 50 + 1, 0], [1733400000000000, 0], [1733400000000000, 1023], [2 ** 53 - 1, 1023], [1765000000123456, 517], [1765000000123456, 31],
]) {
  tids.push({ timestamp: ts, clockid: clk, tid: TID.fromTime(ts, clk).toString() })
}

// ---------------------------------------------------------------- datetimes
const datetimes = [
  '2026-12-05T10:00:00Z', '2026-12-05T10:00:00.000Z', '2026-12-05T10:00:00.123456789Z',
  '2026-12-05T11:00:00+01:00', '2026-12-05T10:00:00-00:00', '2026-12-05T10:00:00+00:00',
  '2024-02-30T00:00:00Z', '2023-02-29T00:00:00Z', '2024-04-31T00:00:00Z', '2024-02-29T23:59:60Z',
  '2024-01-01T24:00:00Z', '0000-01-01T00:00:00+01:00', '0000-01-01T00:00:00Z', '0000-01-01T00:00:00-01:00',
  '9999-12-31T23:59:59Z', '9999-12-31T23:59:59-01:00', '2026-12-05', '2026-12-05T10:00Z',
  '2026-12-05 10:00:00Z', '2026-12-05t10:00:00z', '2026-13-05T10:00:00Z', '2026-12-32T10:00:00Z',
  '2026-12-00T10:00:00Z', '2026-00-05T10:00:00Z', '2026-12-05T10:00:00.Z', '2026-12-05T10:00:00+24:00',
  '2026-12-05T10:00:00+23:59', '2026-12-05T10:00:00.1Z', '2026-12-05T10:00:00.19Z', '2026-12-05T10:00:00.999999Z',
  '1970-01-01T00:00:00Z', '1969-12-31T23:59:59.999Z', '2026-12-05T10:00:00+0100', '+002026-12-05T10:00:00Z',
  '2026-12-05T10:00:00.' + '1'.repeat(40) + 'Z', '2026-12-05T10:00:00.' + '1'.repeat(41) + 'Z',
  '2026-02-31T23:30:00-01:00', '2026-12-31T23:59:59-23:59', '0001-01-01T00:00:00Z', '0000-01-01T00:59:59+01:00',
  '0000-01-01T01:00:00+01:00',
]
const dt = datetimes.map((s) => {
  const valid = isDatetimeString(s)
  return { s, valid, ms: valid ? new Date(s).getTime() : null }
})

// ---------------------------------------------------------------- syntax
const tidStrs = ['3mfa2xyzabc22', '2222222222222', 'jzzzzzzzzzzzz', 'kzzzzzzzzzzzz', '3mfa2xyzabc2', '3mfa2xyzabc221', '3MFA2XYZABC22', '3mfa2xyzabc21', '1mfa2xyzabc22', '3mfa2xyzab-22']
const rkeys = ['self', '3mfa2xyzabc22', '.', '..', '...', 'a'.repeat(512), 'a'.repeat(513), '', 'a/b', 'a b', 'ok:~_-.', 'é', '3mfa-20261205', 'a?b', 'a#b']
const nsids = ['at.todos.item', 'com.example.timer.estimate', 'a.b.c', 'a.b', 'com.example', 'com.example.3d', 'com.example.d3', 'com.example.foo-bar', 'com.ex-ample.foo', '3com.example.foo', 'com.-example.foo', 'com.example-.foo', 'com..example', 'com.example.foo.', 'com.example.fooBar', 'a.' + 'b'.repeat(63) + '.c', 'a.' + 'b'.repeat(64) + '.c', 'com.example.' + 'x'.repeat(63), 'com.example.' + 'x'.repeat(64), 'COM.EXAMPLE.FOO', 'com.3example.foo', 'c.e.f', 'com.example.f_o']
const dids = ['did:plc:abc', 'did:web:example.com', 'did:web:localhost%3A2583', 'did:plc:', 'did:PLC:abc', 'did:plc:abc:', 'did:plc:abc%', 'did:plc:a.b-c_d', 'DID:plc:abc', 'did:plc:abc/def', 'did:x:' + 'a'.repeat(2042), 'did:x:' + 'a'.repeat(2043), 'did::abc']
const syntax = {
  tid: tidStrs.map((s) => ({ s, valid: isValidTid(s) })),
  recordKey: rkeys.map((s) => ({ s, valid: isValidRecordKey(s) })),
  nsid: nsids.map((s) => ({ s, valid: isValidNsid(s) })),
  did: dids.map((s) => ({ s, valid: isValidDid(s) })),
}

// ---------------------------------------------------------------- repo commit from records
const repo = new RepoCommit()
const recs = []
for (const v of values.slice(0, 2)) {
  const cid = (await cidForLex(jsonToLex(v))).toString()
  recs.push({ collection: v.$type, rkey: '3mfa2xyzabc22', cid })
}
const rc = RepoCommit.fromRecords(recs.map((r) => ({ ...r, cid: { toString: () => r.cid } })))

writeFileSync(
  process.argv[2] ?? 'vectors.json',
  JSON.stringify({ generator: 'official @atproto JS libraries', lthash, cids, jsonText, tids, datetimes: dt, syntax, repoCommit: { records: recs, digest: hex(rc.setHash.digest()) } }, null, 1),
)
console.log('ok', { lthash: lthash.length, cids: cids.length, jsonText: jsonText.length, tids: tids.length, datetimes: dt.length })
