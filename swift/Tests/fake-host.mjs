// Serves the transport tests' fake atproto network (js/atproto/test/host.ts,
// built from @atproto/space's host-side code) over HTTP, for the Swift
// package's interop tests. Prints the port it listens on, on 127.0.0.1.
//
// From the repository root, after `yarn install`:
//   node swift/Tests/fake-host.mjs
//
// Each test makes a world of its own (POST /_test/world) and names it in an
// `X-World` header. The real origin a request was for (`https://pds.test`,
// `https://plc.directory`) comes in `X-Origin`. A request with
// `Authorization: DPoP <did>` is that account's OAuth session: the fake
// doesn't check tokens, only that a DPoP proof came with it.
import { createServer } from 'node:http'
import { FakeHost } from '../../js/atproto/test/host.ts'

const worlds = new Map()

async function read(req) {
  const chunks = []
  for await (const chunk of req) chunks.push(chunk)
  return Buffer.concat(chunks)
}

async function reply(res, response) {
  const headers = {}
  response.headers.forEach((value, key) => {
    headers[key] = value
  })
  res.writeHead(response.status, headers)
  res.end(Buffer.from(await response.arrayBuffer()))
}

async function control(path, world, body) {
  if (path === '/_test/world') {
    const { dids, spaces, scope } = JSON.parse(body.toString())
    const host = await FakeHost.create(dids)
    host.scope = scope
    for (const { space, writers } of spaces) host.createSpace(space, writers)
    const id = String(worlds.size + 1)
    worlds.set(id, host)
    return Response.json({ world: id })
  }
  const host = worlds.get(world)
  if (!host) return Response.json({ error: 'NoWorld' }, { status: 400 })
  if (path === '/_test/log') return Response.json(host.log)
  if (path === '/_test/tamper') {
    host.tamperMacs = JSON.parse(body.toString()).tamper
    return Response.json({})
  }
  return Response.json({ error: 'NotFound' }, { status: 404 })
}

const server = createServer(async (req, res) => {
  try {
    const body = await read(req)
    const url = new URL(req.url, 'http://127.0.0.1')
    const world = req.headers['x-world']
    if (url.pathname.startsWith('/_test/')) return await reply(res, await control(url.pathname, world, body))
    const host = worlds.get(world)
    if (!host) return await reply(res, Response.json({ error: 'NoWorld' }, { status: 400 }))

    const headers = new Headers()
    for (const [key, value] of Object.entries(req.headers)) {
      if (!['host', 'x-world', 'x-origin', 'content-length', 'connection'].includes(key)) headers.set(key, String(value))
    }
    const init = { method: req.method, headers, ...(req.method === 'POST' ? { body } : {}) }
    const auth = headers.get('authorization') ?? ''
    let response
    if (auth.startsWith('DPoP ')) {
      if (!headers.get('dpop')) return await reply(res, Response.json({ error: 'InvalidToken', message: 'no DPoP proof' }, { status: 401 }))
      const did = auth.slice('DPoP '.length)
      headers.delete('authorization')
      headers.delete('dpop')
      response = await host.agent(did).fetchHandler(url.pathname + url.search, init)
    } else {
      response = await host.fetch(new URL(url.pathname + url.search, req.headers['x-origin']), init)
    }
    await reply(res, response)
  } catch (e) {
    await reply(res, Response.json({ error: 'FakeHostFailed', message: String(e?.stack ?? e) }, { status: 500 }))
  }
})

server.listen(0, '127.0.0.1', () => console.log(server.address().port))
