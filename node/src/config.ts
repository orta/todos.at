import { homedir } from 'node:os'
import { join } from 'node:path'

/**
 * Where attodo keeps its files: `$ATTODO_HOME`, else
 * `$XDG_CONFIG_HOME/attodo`, else `~/.config/attodo`.
 */
export function attodoHome(): string {
  if (process.env.ATTODO_HOME) return process.env.ATTODO_HOME
  const base = process.env.XDG_CONFIG_HOME || join(homedir(), '.config')
  return join(base, 'attodo')
}

/** The OAuth scopes the CLI asks for (SPEC §3.5). */
export const OAUTH_SCOPE = [
  'atproto',
  'space:at.todos.personalSpace?manage=create',
  'space:at.todos.personalSpace',
  'space:at.todos.sharedSpace?authority=*',
].join(' ')
