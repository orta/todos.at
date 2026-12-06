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
