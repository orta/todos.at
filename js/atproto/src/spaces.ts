/**
 * Finding the user's spaces (SPEC §3.3): the personal space, created if
 * missing, and the shared lists they've joined.
 */
import { SpaceClient, lexicons as spaceLexicons, personalspace } from '@atproto/lex-space'
import { xrpc, XrpcResponseError, type AccountAgent } from '@atproto/lex-client'
import * as lexicons from './lexicons/index.js'

/** The user's spaces, as references. */
export type Spaces = { personal: string; shared: string[] }

/** The space types (SPEC §3). */
export const PERSONAL_SPACE = 'at.todos.personalSpace'
export const SHARED_SPACE = 'at.todos.sharedSpace'

/**
 * The OAuth scopes an attodo app asks for (SPEC §3.5). An app that finds
 * lists through groups adds `include:org.atgrp.authParticipate` and
 * `space:org.atgrp.members?authority=*&action=read`.
 */
export const OAUTH_SCOPE = [
  'atproto',
  `space:${PERSONAL_SPACE}?manage=create`,
  `space:${PERSONAL_SPACE}`,
  `space:${SHARED_SPACE}?authority=*`,
].join(' ')

const listSpaces = spaceLexicons.com.atproto.space.listSpaces

export function personalSpaceRef(did: string): string {
  return `at:space/${did}/${PERSONAL_SPACE}/self`
}

/**
 * Every space of `spaceType` the account owns or has written to, or only
 * those whose authority is `spaceDid`. Listing every authority's needs
 * `authority=*` for the type in the session's scope, as `space:…sharedSpace`
 * has; a personal space grant covers only the user's own (SPEC §3.5).
 */
export async function listSpacesOfType(agent: AccountAgent, spaceType: string, spaceDid?: AccountAgent['did']): Promise<string[]> {
  const out: string[] = []
  let cursor: string | undefined
  for (;;) {
    const { body } = await xrpc(agent, listSpaces, {
      params: {
        spaceType: spaceType as `${string}.${string}.${string}`,
        limit: 100,
        ...(spaceDid ? { spaceDid } : {}),
        ...(cursor ? { cursor } : {}),
      },
    })
    for (const s of body.spaces) out.push(s.space)
    if (!body.cursor || body.cursor === cursor || body.spaces.length === 0) return out
    cursor = body.cursor
  }
}

/**
 * The personal space, created if the account has none. `SpaceAlreadyExists`
 * counts as success: another device may have won the race (§3.1).
 */
export async function ensurePersonalSpace(agent: AccountAgent): Promise<string> {
  const ref = personalSpaceRef(agent.did)
  const found = await listSpacesOfType(agent, PERSONAL_SPACE, agent.did)
  if (found.includes(ref)) return ref
  try {
    await SpaceClient.createSpace(agent, lexicons.at.todos.personalSpace, {
      policy: personalspace.policy.$build({}),
    })
  } catch (e) {
    if (!(e instanceof XrpcResponseError && e.error === 'SpaceAlreadyExists')) throw e
  }
  return ref
}

/** The shared lists the user has joined (§3.3). Groups' members spaces are not watched yet. */
export async function joinedSharedSpaces(agent: AccountAgent): Promise<string[]> {
  return listSpacesOfType(agent, SHARED_SPACE)
}

/** The personal space, created if missing, and the shared lists the user has joined. */
export async function findSpaces(agent: AccountAgent): Promise<Spaces> {
  return { personal: await ensurePersonalSpace(agent), shared: await joinedSharedSpaces(agent) }
}
