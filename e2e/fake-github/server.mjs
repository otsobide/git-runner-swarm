// Stands in for GitHub's REST API, as far as the panel asks it:
//
//   POST   /repos/{owner}/{repo}/actions/runners/registration-token
//   POST   /orgs/{org}/actions/runners/registration-token
//   GET    /repos/{owner}/{repo}/actions/runners, /orgs/{org}/actions/runners
//   DELETE /repos/{owner}/{repo}/actions/runners/{id}, /orgs/{org}/...
//
// answered only to the token the panel is given (FAKE_GITHUB_TOKEN), as
// GitHub answers only a token it knows. Nothing registers with it: the
// runners it lists are those a test has it list.
//
// For the tests, under /_fake, which GitHub does not have:
//
//   GET    /_fake/asked            everything the panel asked, in order
//   PUT    /_fake/runners/{scope}  has it list these runners for a scope,
//                                  `repos/{owner}/{repo}` or `orgs/{org}`
//   GET    /_fake/runners/{scope}  the runners it lists for a scope
//   DELETE /_fake                  forgets all of it
import { createServer } from 'node:http'

const token = process.env.FAKE_GITHUB_TOKEN ?? 'e2e-github-token'
const port = Number(process.env.PORT ?? 8080)

/** What the panel asked: `{ method, path, authorization }`, in order. */
let asked = []
/** The runners listed for each scope: `{ id, name, status, busy }`. */
let runners = new Map()
let issued = 0
let nextId = 1

const scopeOf = /^\/(repos\/[^/]+\/[^/]+|orgs\/[^/]+)\/actions\/runners(\/.*)?$/

function answer(response, status, body) {
  const text = body === undefined ? '' : JSON.stringify(body)
  response.writeHead(status, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(text) })
  response.end(text)
}

async function bodyOf(request) {
  let text = ''
  for await (const chunk of request) text += chunk
  return text === '' ? undefined : JSON.parse(text)
}

/** What the tests ask of the stand-in itself. */
async function control(request, response, path) {
  if (path === '/_fake/asked' && request.method === 'GET') return answer(response, 200, asked)
  if (path === '/_fake' && request.method === 'DELETE') {
    asked = []
    runners = new Map()
    return answer(response, 204)
  }
  const scope = path.startsWith('/_fake/runners/') ? path.slice('/_fake/runners/'.length).toLowerCase() : null
  if (scope !== null && request.method === 'GET') return answer(response, 200, runners.get(scope) ?? [])
  if (scope !== null && request.method === 'PUT') {
    const listed = (await bodyOf(request)).map((runner) => ({
      id: nextId++,
      name: runner.name,
      status: runner.status ?? 'online',
      busy: runner.busy ?? false,
    }))
    runners.set(scope, listed)
    return answer(response, 200, listed)
  }
  return answer(response, 404, { message: 'Not Found' })
}

/** What the panel asks, answered as GitHub answers it. */
function github(request, response, url) {
  const authorization = request.headers.authorization ?? ''
  asked.push({ method: request.method, path: url.pathname + url.search, authorization })
  if (authorization !== `Bearer ${token}`) return answer(response, 401, { message: 'Bad credentials' })

  const match = scopeOf.exec(url.pathname)
  if (match === null) return answer(response, 404, { message: 'Not Found' })
  const scope = match[1].toLowerCase()
  const rest = match[2] ?? ''
  const listed = runners.get(scope) ?? []

  if (request.method === 'POST' && rest === '/registration-token') {
    issued += 1
    return answer(response, 201, {
      token: `FAKE-REGISTRATION-TOKEN-${issued}`,
      expires_at: new Date(Date.now() + 3_600_000).toISOString(),
    })
  }
  if (request.method === 'GET' && rest === '') {
    const size = Number(url.searchParams.get('per_page') ?? 30)
    const page = Number(url.searchParams.get('page') ?? 1)
    return answer(response, 200, {
      total_count: listed.length,
      runners: listed
        .slice((page - 1) * size, page * size)
        .map((runner) => ({ ...runner, os: 'linux', ephemeral: false, labels: [] })),
    })
  }
  if (request.method === 'DELETE' && /^\/\d+$/.test(rest)) {
    const id = Number(rest.slice(1))
    if (!listed.some((runner) => runner.id === id)) return answer(response, 404, { message: 'Not Found' })
    runners.set(
      scope,
      listed.filter((runner) => runner.id !== id),
    )
    return answer(response, 204)
  }
  return answer(response, 404, { message: 'Not Found' })
}

createServer((request, response) => {
  const url = new URL(request.url, 'http://fake-github')
  const handled = url.pathname.startsWith('/_fake')
    ? control(request, response, url.pathname)
    : Promise.resolve(github(request, response, url))
  handled.catch((error) => answer(response, 500, { message: String(error) }))
}).listen(port, () => console.log(`standing in for GitHub on :${port}`))

// Stopped at once when asked to, as the tests' Compose project is.
process.on('SIGTERM', () => process.exit(0))
