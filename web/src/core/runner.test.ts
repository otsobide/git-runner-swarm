import { describe, expect, it } from 'vitest'

import {
  canStart,
  canStop,
  cpusText,
  createdAgo,
  githubText,
  groupByOwner,
  healthOf,
  isBusy,
  isFiltering,
  jobText,
  jobWarning,
  labelsOf,
  limitsText,
  logClock,
  logMoment,
  memoryText,
  ownersOf,
  repositoriesOf,
  type Runner,
  statusText,
  summarize,
  toQuery,
} from './runner'

function runner(overrides: Partial<Runner> = {}): Runner {
  return {
    id: '67e55044-10b1-426f-9247-bb680e5fe0c8',
    forge: 'github',
    url: 'https://github.com/otsobide/mindweaver',
    owner: 'otsobide',
    repository: 'mindweaver',
    scope: 'repository',
    name: 'builder',
    labels: ['gpu'],
    lifecycle: 'persistent',
    cpus: null,
    memory: null,
    host_docker: false,
    host_gpu: false,
    image: 'ghcr.io/actions/actions-runner:latest',
    status: 'running',
    exit_code: null,
    registration_failed: false,
    created_at: 1_700_000_000,
    busy: false,
    job: null,
    replace: false,
    github: null,
    docker: 'none',
    ...overrides,
  }
}

describe('healthOf', () => {
  it('takes a running runner for up', () => {
    expect(healthOf(runner())).toBe('up')
  })

  it('takes a runner being restarted for trouble', () => {
    expect(healthOf(runner({ status: 'restarting', exit_code: 1 }))).toBe('trouble')
  })

  it('takes a runner that exited cleanly for idle and one that failed for down', () => {
    expect(healthOf(runner({ status: 'exited', exit_code: 0 }))).toBe('idle')
    expect(healthOf(runner({ status: 'exited', exit_code: 1 }))).toBe('down')
    expect(healthOf(runner({ status: 'dead' }))).toBe('down')
  })
})

describe('statusText', () => {
  it('says why a runner is being restarted', () => {
    expect(statusText(runner({ status: 'restarting', exit_code: 1 }))).toBe(
      'Restarting after exiting with 1',
    )
  })

  it('tells a failed runner from a stopped one', () => {
    expect(statusText(runner({ status: 'exited', exit_code: 1 }))).toBe('Failed, exited with 1')
    expect(statusText(runner({ status: 'exited', exit_code: 0 }))).toBe('Stopped')
  })

  it('says a runner could not register, rather than the code it exited with', () => {
    const unregistered = runner({ status: 'exited', exit_code: 78, registration_failed: true })

    expect(statusText(unregistered)).toBe('Could not register')
    expect(statusText({ ...unregistered, status: 'restarting' })).toBe('Could not register')
    expect(healthOf(unregistered)).toBe('down')
  })

  it('says an ephemeral runner that exited cleanly is done with its job', () => {
    expect(statusText(runner({ status: 'exited', exit_code: 0, lifecycle: 'ephemeral' }))).toBe(
      'Done with its job',
    )
  })

  it('says which job a running runner is running, and nothing more of one that runs none', () => {
    expect(statusText(runner({ busy: true, job: 'build' }))).toBe('Running job build')
    expect(statusText(runner({ busy: true, job: 'test (ubuntu-24.04, 22)' }))).toBe(
      'Running job test (ubuntu-24.04, 22)',
    )
    expect(statusText(runner())).toBe('Running')
  })

  it('says a runner is running a job when it is, though the job has no name', () => {
    expect(statusText(runner({ busy: true }))).toBe('Running a job')
  })

  it('keeps a runner that is running a job as healthy as one that is not', () => {
    expect(healthOf(runner({ busy: true, job: 'build' }))).toBe('up')
  })
})

describe('isBusy', () => {
  it('takes a runner for busy while it is running a job, named or not', () => {
    expect(isBusy(runner({ busy: true, job: 'build' }))).toBe(true)
    expect(isBusy(runner({ busy: true }))).toBe(true)
    expect(isBusy(runner())).toBe(false)
    expect(isBusy(runner({ status: 'exited', exit_code: 0 }))).toBe(false)
  })

  it('takes a running runner GitHub has at a job for busy, though its log does not say so', () => {
    const atWorkOnGitHub = { status: 'online' as const, busy: true }

    expect(isBusy(runner({ github: atWorkOnGitHub }))).toBe(true)
    expect(isBusy(runner({ github: { status: 'online', busy: false } }))).toBe(false)
    expect(isBusy(runner({ status: 'exited', exit_code: 0, github: atWorkOnGitHub }))).toBe(false)
  })
})

describe('jobText and jobWarning', () => {
  it('names the job a runner is running, or says a job when it has no name for it', () => {
    expect(jobText(runner({ busy: true, job: 'deploy: production' }))).toBe('job deploy: production')
    expect(jobText(runner({ busy: true }))).toBe('a job')
  })

  it('warns that a busy runner’s job will be cancelled, and of nothing for an idle one', () => {
    expect(jobWarning(runner({ busy: true, job: 'build' }))).toBe(
      'It is running job build, which will be cancelled.',
    )
    expect(jobWarning(runner({ busy: true }))).toBe('It is running a job, which will be cancelled.')
    expect(jobWarning(runner())).toBeNull()
  })
})

describe('canStart and canStop', () => {
  it('offers to stop a running runner, and to start a stopped one', () => {
    expect([canStart(runner()), canStop(runner())]).toEqual([false, true])
    const stopped = runner({ status: 'exited', exit_code: 0 })
    expect([canStart(stopped), canStop(stopped)]).toEqual([true, false])
  })

  it('offers to stop a runner caught restarting', () => {
    expect(canStop(runner({ status: 'restarting' }))).toBe(true)
  })
})

describe('groupByOwner', () => {
  it('groups runners by owner, in alphabetical order, whatever the case', () => {
    const groups = groupByOwner([
      runner({ owner: 'zeta', url: 'https://github.com/zeta/app', name: 'z' }),
      runner({ owner: 'otsobide', name: 'a' }),
      runner({ owner: 'Otsobide', url: 'https://github.com/Otsobide', repository: null, name: 'b' }),
    ])

    expect(groups.map((group) => [group.owner, group.runners.map((r) => r.name)])).toEqual([
      ['otsobide', ['a', 'b']],
      ['zeta', ['z']],
    ])
  })

  it('keeps owners of the same name on different forges apart', () => {
    const groups = groupByOwner([
      runner(),
      runner({ url: 'http://gitea.lan:3000/otsobide/mindweaver' }),
    ])

    expect(groups.map((group) => group.host)).toEqual(['gitea.lan:3000', 'github.com'])
  })
})

describe('summarize', () => {
  it('counts runners by health', () => {
    expect(
      summarize([
        runner(),
        runner(),
        runner({ status: 'restarting' }),
        runner({ status: 'exited', exit_code: 1 }),
      ]),
    ).toEqual({ up: 2, trouble: 1, down: 1, idle: 0 })
  })
})

describe('the options filters offer', () => {
  const runners = [
    runner({ owner: 'otsobide', repository: 'mindweaver', labels: ['gpu', 'large'] }),
    runner({ owner: 'Otsobide', repository: null, labels: ['GPU'] }),
    runner({ owner: 'acme', repository: 'site', labels: [] }),
  ]

  it('lists each owner once, in alphabetical order', () => {
    expect(ownersOf(runners)).toEqual(['acme', 'otsobide'])
  })

  it('lists the repositories of an owner, or of every owner', () => {
    expect(repositoriesOf(runners)).toEqual(['mindweaver', 'site'])
    expect(repositoriesOf(runners, 'OTSOBIDE')).toEqual(['mindweaver'])
  })

  it('lists each label once, whatever its case', () => {
    expect(labelsOf(runners)).toEqual(['gpu', 'large'])
  })
})

describe('toQuery and isFiltering', () => {
  it('leaves empty filters out of the query', () => {
    const query = toQuery({ owner: 'otsobide', status: '', q: '  build ' })

    expect(query.toString()).toBe('owner=otsobide&q=build')
  })

  it('tells filters that narrow from filters that do not', () => {
    expect(isFiltering({ owner: '', q: ' ' })).toBe(false)
    expect(isFiltering({ status: 'running' })).toBe(true)
  })
})

describe('createdAgo', () => {
  const now = new Date(1_700_000_000_000)

  it('says how long ago a runner was created', () => {
    expect(createdAgo(runner({ created_at: 1_700_000_000 - 30 }), now)).toBe('just now')
    expect(createdAgo(runner({ created_at: 1_700_000_000 - 5 * 60 }), now)).toBe('5 minutes ago')
    expect(createdAgo(runner({ created_at: 1_700_000_000 - 3 * 3600 }), now)).toBe('3 hours ago')
    expect(createdAgo(runner({ created_at: 1_700_000_000 - 86_400 }), now)).toBe('yesterday')
  })
})

describe('what a runner may use of its host', () => {
  it('reads a memory limit in binary units', () => {
    expect(memoryText('4g')).toBe('4 GiB')
    expect(memoryText('1536m')).toBe('1536 MiB')
    expect(memoryText('2t')).toBe('2 TiB')
    expect(memoryText('6145k')).toBe('6145 KiB')
    expect(memoryText('6291457b')).toBe('6291457 bytes')
  })

  it('reads a CPU limit as a number of CPUs', () => {
    expect(cpusText('1')).toBe('1 CPU')
    expect(cpusText('2')).toBe('2 CPUs')
    expect(cpusText('0.5')).toBe('0.5 CPUs')
  })

  it('says what is limited, and nothing when nothing is', () => {
    expect(limitsText(runner({ cpus: '2', memory: '4g' }))).toBe('Up to 2 CPUs and 4 GiB of memory')
    expect(limitsText(runner({ cpus: '0.5' }))).toBe('Up to 0.5 CPUs')
    expect(limitsText(runner({ memory: '512m' }))).toBe('Up to 512 MiB of memory')
    expect(limitsText(runner())).toBeNull()
  })
})

describe('githubText', () => {
  it('says what GitHub says of a runner, in words', () => {
    expect(githubText(runner({ github: { status: 'online', busy: false } }))).toBe('Idle on GitHub')
    expect(githubText(runner({ github: { status: 'online', busy: true } }))).toBe('Busy on GitHub')
    expect(githubText(runner({ github: { status: 'offline', busy: false } }))).toBe('Offline on GitHub')
    expect(githubText(runner({ github: { status: 'unregistered', busy: false } }))).toBe('Not registered on GitHub')
  })

  it('says nothing when the panel does not know what GitHub says', () => {
    expect(githubText(runner({ github: null }))).toBeNull()
  })
})

describe('when a line was logged', () => {
  const time = '2026-11-10T07:07:20.123Z'
  const date = new Date(time)
  const two = (part: number) => String(part).padStart(2, '0')

  it('reads as a clock in this time zone', () => {
    expect(logClock(time)).toBe(`${two(date.getHours())}:${two(date.getMinutes())}:${two(date.getSeconds())}`)
    expect(logClock(time)).toMatch(/^\d\d:\d\d:\d\d$/)
  })

  it('reads in full with its day and its millisecond', () => {
    expect(logMoment(time)).toContain(String(date.getFullYear()))
    expect(logMoment(time)).toContain(logClock(time))
    expect(logMoment(time)).toContain('123')
  })
})
