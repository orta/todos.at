/**
 * attodo-atproto/node: signing in from a Node app, and keeping the session
 * and the device in files only the user can read. It needs
 * `@atproto/oauth-client-node`.
 */
export { currentAccount, login, logout, oauthClient, restoreSession, type Account } from './oauth.js'
export { JsonFileStore, fileStorage, readJson, writeFileAtomic, writeJson } from './files.js'
