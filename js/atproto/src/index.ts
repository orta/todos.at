/**
 * attodo-atproto: the attodo sync engine (`attodo-sync`) on atproto. A
 * `Transport` over `@atproto/lex-space`, finding the user's spaces, the app
 * around the engine (`Controller`), and the `at.todos.*` lexicons. Signing
 * in and keeping files in Node are in `attodo-atproto/node`.
 */
export {
  Controller,
  addDays,
  isEditFailure,
  localToday,
  type ControllerEvent,
  type ControllerOptions,
  type DeviceStorage,
  type ListName,
  type SpaceInfo,
  type Status,
} from './controller.js'
export { LexSpaceTransport, canonicalCid, toTransportError } from './transport.js'
export {
  OAUTH_SCOPE,
  PERSONAL_SPACE,
  SHARED_SPACE,
  ensurePersonalSpace,
  findSpaces,
  joinedSharedSpaces,
  listSpacesOfType,
  personalSpaceRef,
  type Spaces,
} from './spaces.js'
/** The `at.todos.*` lexicons, generated from `lexicons/` by `@atproto/lex`. */
export * as lexicons from './lexicons/index.js'
