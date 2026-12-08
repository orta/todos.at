// Generates the dates that the `rrule` npm package (2.8.1) gives for rules
// SPEC §7 allows, so the engine's can be checked against them. Run it from a
// folder where `npm install rrule@2.8.1` has run:
//
//   node gen-rrule-vectors.mjs > rrule-vectors.json
//
// The rules are chosen at random from a fixed seed, plus some by hand.
import { createRequire } from 'node:module'
const { RRule } = createRequire(`${process.cwd()}/`)('rrule')

let seed = 20261207
const rand = (n) => {
  seed = (Math.imul(seed, 1103515245) + 12345) >>> 0
  return Math.floor((seed / 2 ** 32) * n)
}
const pick = (xs) => xs[rand(xs.length)]
const some = (f, max) => [...new Set(Array.from({ length: 1 + rand(max) }, f))].join(',')
const DAYS = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU']

function rule() {
  const freq = pick(['DAILY', 'WEEKLY', 'MONTHLY', 'YEARLY'])
  const parts = [`FREQ=${freq}`]
  if (rand(2)) parts.push(`INTERVAL=${1 + rand(5)}`)
  const ordinals = freq === 'MONTHLY' || freq === 'YEARLY'
  let set = false
  if (rand(2)) {
    // With an ordinal on every day or on none: given both (`-1TH,TU`), rrule
    // takes the days that match both, where RFC 5545 means either.
    const nth = ordinals && rand(2)
    parts.push(`BYDAY=${some(() => (nth ? pick([1, 2, 3, 4, 5, -1, -2]) : '') + pick(DAYS), 3)}`)
    set = true
  }
  if (freq !== 'WEEKLY' && rand(3) === 0) {
    parts.push(`BYMONTHDAY=${some(() => pick([1, 2, 13, 15, 28, 29, 30, 31, -1, -2, -31]), 4)}`)
    set = true
  }
  if (rand(4) === 0) {
    parts.push(`BYMONTH=${some(() => 1 + rand(12), 4)}`)
    set = true
  }
  // Where rrule and RFC 5545 part ways: rrule gives a day that two positions
  // pick twice, takes -2 of a single day to be that day, and starts the first
  // week's count at the anchor.
  if (set && rand(4) === 0) parts.push(`BYSETPOS=${freq === 'WEEKLY' ? -1 : pick(['1', '2', '3', '-1', '1,2', '2,3'])}`)
  const end = rand(4)
  if (end === 0) parts.push(`COUNT=${1 + rand(12)}`)
  if (end === 1) parts.push(`UNTIL=20${27 + rand(5)}${pick(['0228', '0630', '1231'])}`)
  return parts.join(';')
}

const anchors = ['2026-12-07', '2026-01-31', '2024-02-29', '2025-12-31', '2026-03-01', '2023-07-15']
const byHand = [
  'FREQ=MONTHLY;BYMONTHDAY=-1',
  'FREQ=MONTHLY;BYDAY=2TU',
  'FREQ=MONTHLY;BYDAY=-1FR',
  'FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1',
  'FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13',
  'FREQ=YEARLY;BYDAY=20MO',
  'FREQ=YEARLY;BYDAY=-1SU',
  'FREQ=YEARLY;BYMONTH=11;BYDAY=4TH',
  'FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,SU',
]
const iso = (d) => d.toISOString().slice(0, 10)
const out = []
for (const text of [...byHand, ...Array.from({ length: 600 }, rule)]) {
  const anchor = pick(anchors)
  const options = RRule.parseString(text)
  options.dtstart = new Date(`${anchor}T00:00:00Z`)
  if (options.until) options.until = new Date(`${iso(options.until)}T00:00:00Z`)
  const dates = new RRule(options).between(options.dtstart, new Date('2036-01-01T00:00:00Z'), true, (_, n) => n < 24).map(iso)
  out.push({ rule: text, anchor, dates })
}
process.stdout.write(`[\n${out.map((v) => JSON.stringify(v)).join(',\n')}\n]\n`)
