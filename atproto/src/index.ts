/**
 * attodo-atproto: the attodo sync engine (`attodo-sync`) on atproto. A
 * `Transport` over `@atproto/lex-space`, finding the user's spaces, and the
 * `at.todos.*` lexicons.
 */
export { LexSpaceTransport, canonicalCid, toTransportError } from './transport.js'
export {
  OAUTH_SCOPE,
  PERSONAL_SPACE,
  SHARED_SPACE,
  ensurePersonalSpace,
  joinedSharedSpaces,
  listSpacesOfType,
  personalSpaceRef,
} from './spaces.js'
/** The `at.todos.*` lexicons, generated from `lexicons/` by `@atproto/lex`. */
export * as lexicons from './lexicons/index.js'
