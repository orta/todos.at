/**
 * The terminal UI: lists on the left, to-dos on the right, one key per action.
 * Everything goes through the `Controller`; this file only draws and maps keys.
 */
import { Box, Text, useApp, useInput, useWindowSize } from 'ink'
import TextInput from 'ink-text-input'
import { useEffect, useReducer, useState } from 'react'
import { addDays, isEditFailure, type Controller, type Listed, type ListName, type Row, type When } from '../app/controller.js'

type View = { kind: 'list'; name: ListName; label: string } | { kind: 'space'; space: string; label: string }

const LISTS: { name: ListName; label: string }[] = [
  { name: 'inbox', label: 'Inbox' },
  { name: 'today', label: 'Today' },
  { name: 'upcoming', label: 'Upcoming' },
  { name: 'anytime', label: 'Anytime' },
  { name: 'someday', label: 'Someday' },
  { name: 'logbook', label: 'Logbook' },
  { name: 'trash', label: 'Trash' },
]

/** Where `n` puts a new to-do from each list. */
const NEW_IN: Record<ListName, When> = {
  inbox: 'inbox',
  today: 'today',
  evening: 'evening',
  upcoming: 'tomorrow',
  anytime: 'anytime',
  someday: 'someday',
  logbook: 'inbox',
  trash: 'inbox',
}

const SCHEDULE_KEYS: Record<string, When> = { t: 'today', v: 'evening', m: 'tomorrow', a: 'anytime', s: 'someday', i: 'inbox' }

type Mode = { kind: 'browse' } | { kind: 'add' } | { kind: 'edit'; row: Row } | { kind: 'help' } | { kind: 'confirmDelete'; row: Row }

function useController(c: Controller): number {
  const [tick, bump] = useReducer((n: number) => n + 1, 0)
  useEffect(() => {
    c.on('change', bump)
    c.on('status', bump)
    return () => {
      c.off('change', bump)
      c.off('status', bump)
    }
  }, [c])
  return tick
}

function errorText(e: unknown): string {
  if (isEditFailure(e)) {
    switch (e.code) {
      case 'ReadOnly':
        return 'This list is read-only: you no longer have access to it.'
      case 'TooLarge':
        return 'That is too long to save.'
      case 'InvalidValue':
        return 'That value is not allowed here.'
      case 'Deleted':
        return 'That was deleted on another device.'
      case 'Template':
        return 'That is a repeat still to come: you can do it once it is due.'
      default:
        return e.message
    }
  }
  return e instanceof Error ? e.message : String(e)
}

function syncLine(c: Controller): string {
  const s = c.status
  const parts: string[] = []
  if (s.syncing) parts.push('syncing…')
  else if (s.lastSyncMs) parts.push(`synced ${new Date(s.lastSyncMs).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`)
  else parts.push('not synced yet')
  if (s.pending > 0) parts.push(`${s.pending} to send`)
  if (s.errors.size > 0) parts.push(`${s.errors.size} problem${s.errors.size > 1 ? 's' : ''}`)
  return parts.join(' · ')
}

/** `today`, `tomorrow`, `yesterday`, or the date. */
function dayLabel(date: string, today: string, tomorrow: string, yesterday: string): string {
  return date === today ? 'today' : date === tomorrow ? 'tomorrow' : date === yesterday ? 'yesterday' : date
}

function RowLine({ row, selected, width, days }: { row: Row; selected: boolean; width: number; days: [string, string, string] }) {
  const done = row.state === 'completed'
  const canceled = row.state === 'canceled'
  const box = row.repeats ? '↻' : row.object.collection === 'at.todos.project' ? (done ? '◉' : '◎') : done ? '✔' : canceled ? '✕' : '○'
  const label = (d: string) => dayLabel(d, ...days)
  const meta = [row.evening ? '☾' : '', row.date ? label(row.date) : '', row.deadline ? `⚑ ${label(row.deadline)}` : '', row.project ?? '', row.spaceTitle ? `[${row.spaceTitle}]` : '']
    .filter(Boolean)
    .join('  ')
  const room = Math.max(10, width - meta.length - 6)
  const title = row.title.length > room ? `${row.title.slice(0, room - 1)}…` : row.title
  return (
    <Box>
      <Text color={selected ? 'cyan' : undefined} bold={selected}>
        {selected ? '› ' : '  '}
        {box} <Text strikethrough={done || canceled} dimColor={done || canceled}>{title}</Text>
      </Text>
      <Box flexGrow={1} />
      <Text dimColor>{meta}</Text>
    </Box>
  )
}

export function App({ controller: c, account }: { controller: Controller; account: string }) {
  useController(c)
  const { exit } = useApp()
  const { columns, rows: height } = useWindowSize()
  const [viewIndex, setViewIndex] = useState(1)
  const [cursor, setCursor] = useState(0)
  const [mode, setMode] = useState<Mode>({ kind: 'browse' })
  const [input, setInput] = useState('')
  const [message, setMessage] = useState<string | undefined>()

  const lists = c.lists()
  const today = c.today()
  const shift = (n: number) => addDays(today, n)
  const days: [string, string, string] = [shift(0), shift(1), shift(-1)]
  const shared = c.spaces().filter((s) => s.kind === 'shared')
  const views: View[] = [
    ...LISTS.map((l) => ({ kind: 'list' as const, ...l })),
    ...shared.map((s) => ({ kind: 'space' as const, space: s.space, label: s.title + (s.readOnly ? ' (read-only)' : '') })),
  ]
  const view = views[Math.min(viewIndex, views.length - 1)]!
  const listed: Listed[] = view.kind === 'list' ? lists[view.name] : c.spaceList(view.space)
  const rows = c.rows(listed)
  const at = Math.min(cursor, Math.max(0, rows.length - 1))
  const current = rows[at]
  const counts = (v: View) => (v.kind === 'list' ? (v.name === 'logbook' || v.name === 'trash' ? '' : String(lists[v.name].length || '')) : String(c.spaceList(v.space).length || ''))

  const act = (f: () => void, done?: string) => {
    try {
      f()
      setMessage(done)
    } catch (e) {
      setMessage(errorText(e))
    }
  }

  const quit = () => {
    void c.close().finally(() => exit())
  }

  useInput((ch, key) => {
    if (mode.kind === 'help') {
      setMode({ kind: 'browse' })
      return
    }
    if (mode.kind === 'add' || mode.kind === 'edit') {
      if (key.escape) setMode({ kind: 'browse' })
      return
    }
    if (mode.kind === 'confirmDelete') {
      if (ch === 'y') act(() => c.deleteForever(mode.row.object), 'Deleted.')
      setMode({ kind: 'browse' })
      return
    }
    if (ch === 'q' || (key.ctrl && ch === 'c')) return quit()
    // Updates are functional: keys typed faster than a render each count.
    const last = Math.max(0, rows.length - 1)
    if (key.upArrow || ch === 'k') setCursor((i) => Math.max(0, Math.min(i, last) - 1))
    else if (key.downArrow || ch === 'j') setCursor((i) => Math.min(last, i + 1))
    else if (key.leftArrow || ch === 'h' || (key.shift && key.tab)) {
      setViewIndex((v) => (v + views.length - 1) % views.length)
      setCursor(0)
    } else if (key.rightArrow || ch === 'l' || key.tab) {
      setViewIndex((v) => (v + 1) % views.length)
      setCursor(0)
    } else if (ch === '?') setMode({ kind: 'help' })
    else if (ch === 'r') void c.sync()
    else if (ch === 'n') {
      setInput('')
      setMode({ kind: 'add' })
    } else if (!current) return
    else if (key.return || ch === ' ' || ch === 'x') act(() => c.toggleDone(current.object))
    else if (ch === 'e') {
      setInput(current.title === '(untitled)' ? '' : current.title)
      setMode({ kind: 'edit', row: current })
    } else if (SCHEDULE_KEYS[ch]) {
      const when = SCHEDULE_KEYS[ch]!
      act(() => c.schedule(current.object, when), `Moved to ${when}.`)
    } else if (ch === 'd' || key.delete || key.backspace) {
      if (current.trashed) setMode({ kind: 'confirmDelete', row: current })
      else act(() => c.trash(current.object), 'Moved to the Trash. (u to put back)')
    } else if (ch === 'u' && current.trashed) act(() => c.trash(current.object, false), 'Put back.')
  })

  const submitAdd = (title: string) => {
    setMode({ kind: 'browse' })
    if (!title.trim()) return
    if (view.kind === 'space') act(() => c.add(title.trim(), 'anytime', view.space))
    else act(() => c.add(title.trim(), NEW_IN[view.name]))
  }

  const submitEdit = (title: string) => {
    if (mode.kind === 'edit' && title.trim() && title.trim() !== mode.row.title) act(() => c.setTitle(mode.row.object, title.trim()))
    setMode({ kind: 'browse' })
  }

  const sidebarWidth = Math.min(28, Math.max(18, ...views.map((v) => v.label.length + 6)))
  const listWidth = Math.max(20, columns - sidebarWidth - 4)
  const visible = Math.max(3, height - 8)
  const first = Math.max(0, Math.min(at - Math.floor(visible / 2), rows.length - visible))
  const problems = [...c.status.errors.entries()]

  return (
    <Box flexDirection="column" width={columns}>
      <Box justifyContent="space-between" paddingX={1}>
        <Text bold>attodo <Text dimColor>· {account}</Text></Text>
        <Text dimColor>{syncLine(c)}</Text>
      </Box>
      <Box borderStyle="round" borderColor="gray" minHeight={visible + 2}>
        <Box flexDirection="column" width={sidebarWidth} paddingRight={1}>
          {views.map((v, i) => (
            <Box key={v.kind === 'list' ? v.name : v.space} justifyContent="space-between">
              <Text color={i === viewIndex ? 'cyan' : undefined} bold={i === viewIndex}>
                {i === viewIndex ? '▸ ' : '  '}
                {v.label}
              </Text>
              <Text dimColor>{counts(v)}</Text>
            </Box>
          ))}
        </Box>
        <Box flexDirection="column" flexGrow={1} paddingLeft={1} borderStyle="single" borderTop={false} borderBottom={false} borderRight={false} borderColor="gray">
          <Text bold>{view.label}</Text>
          {rows.length === 0 ? <Text dimColor>Nothing here. Press n to add a to-do.</Text> : null}
          {rows.slice(first, first + visible).map((r, i) => (
            <RowLine key={`${r.object.space} ${r.object.collection} ${r.object.id}`} row={r} selected={first + i === at} width={listWidth} days={days} />
          ))}
        </Box>
      </Box>
      {mode.kind === 'add' ? (
        <Box paddingX={1}>
          <Text color="cyan">New to-do in {view.label}: </Text>
          <TextInput value={input} onChange={setInput} onSubmit={submitAdd} />
        </Box>
      ) : mode.kind === 'edit' ? (
        <Box paddingX={1}>
          <Text color="cyan">Title: </Text>
          <TextInput value={input} onChange={setInput} onSubmit={submitEdit} />
        </Box>
      ) : mode.kind === 'confirmDelete' ? (
        <Box paddingX={1}>
          <Text color="red">Delete “{mode.row.title}” for good, on every device? (y/n)</Text>
        </Box>
      ) : mode.kind === 'help' ? (
        <Box flexDirection="column" paddingX={1}>
          <Text>↑↓/jk move · ←→/hl/tab switch list · n new · enter/space/x done · e edit title</Text>
          <Text>t today · v this evening · m tomorrow · a anytime · s someday · i inbox</Text>
          <Text>d trash (in Trash: delete for good) · u put back · r sync now · q quit</Text>
          <Text dimColor>Press any key.</Text>
        </Box>
      ) : (
        <Box paddingX={1} flexDirection="column">
          {message ? <Text color="yellow">{message}</Text> : null}
          {problems.slice(0, 2).map(([space, p]) => (
            <Text key={space} color="red" wrap="truncate-end">
              {space === 'discover' ? 'Finding lists' : c.spaceTitle(space)}: {p}
            </Text>
          ))}
          {c.status.rejected.slice(-1).map((r) => (
            <Text key={r} color="red" wrap="truncate-end">
              Not saved: {r}
            </Text>
          ))}
          <Text dimColor>n new · enter done · e edit · t/v/m/a/s schedule · d trash · r sync · ? help · q quit</Text>
        </Box>
      )}
    </Box>
  )
}

/** Sign-in: asks for a handle, then waits for the browser. */
export function Login({ onLogin }: { onLogin: (handle: string, print: (line: string) => void) => Promise<void> }) {
  const { exit } = useApp()
  const [handle, setHandle] = useState('')
  const [lines, setLines] = useState<string[]>([])
  const [busy, setBusy] = useState(false)
  useInput((ch, key) => {
    if (key.escape || (key.ctrl && ch === 'c')) exit()
  })
  const submit = (h: string) => {
    if (!h.trim() || busy) return
    setBusy(true)
    setLines([])
    onLogin(h.trim(), (l) => setLines((ls) => [...ls, l])).catch((e) => {
      setLines((ls) => [...ls, `Could not sign in: ${e instanceof Error ? e.message : String(e)}`])
      setBusy(false)
    })
  }
  return (
    <Box flexDirection="column" padding={1}>
      <Text bold>attodo</Text>
      <Text>Sign in with your Atmosphere account (your Bluesky handle works).</Text>
      <Box marginTop={1}>
        <Text color="cyan">Handle: </Text>
        {busy ? <Text>{handle}</Text> : <TextInput value={handle} onChange={setHandle} onSubmit={submit} placeholder="alice.bsky.social" />}
      </Box>
      {lines.map((l, i) => (
        <Text key={i}>{l}</Text>
      ))}
      {busy ? <Text dimColor>Waiting for the browser… (Esc to cancel)</Text> : null}
    </Box>
  )
}
