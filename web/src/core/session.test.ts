import { describe, expect, it } from 'vitest'

import { aRunner, FakeGateway } from '../testing/fakeGateway'
import { GatewayError } from './gateway'
import { noticingSessionEnd } from './session'

/** A gateway watched for its session ending, and how often it was said to have. */
function watched(gateway: FakeGateway) {
  const told = { ended: 0 }
  return { gateway: noticingSessionEnd(gateway, () => told.ended++), told }
}

describe('noticingSessionEnd', () => {
  it('answers every call as the gateway does', async () => {
    const runner = aRunner({ name: 'builder' })
    const { gateway, told } = watched(new FakeGateway([runner]))

    expect((await gateway.listRunners()).map((runner) => runner.name)).toEqual(['builder'])
    expect((await gateway.stopRunner(runner.id)).status).toBe('exited')
    await expect(gateway.deleteRunner(runner.id)).resolves.toBeUndefined()
    expect(await gateway.listRunners()).toEqual([])

    expect(told.ended).toBe(0)
  })

  it('tells of a call refused for want of a session, and still fails it', async () => {
    const fake = new FakeGateway()
    fake.password = 'correct horse'
    const { gateway, told } = watched(fake)

    await expect(gateway.listRunners()).rejects.toMatchObject({ status: 401 })
    expect(told.ended).toBe(1)

    await expect(gateway.listImages()).rejects.toBeInstanceOf(GatewayError)
    expect(told.ended).toBe(2)
  })

  it('tells of no other failure', async () => {
    const fake = new FakeGateway()
    const { gateway, told } = watched(fake)

    for (const failure of [
      new GatewayError('The panel’s server cannot be reached.', null, null),
      new GatewayError('the container engine cannot be reached', 503, null),
      new GatewayError('this panel is not served as `runners.example.com`', 403, null),
    ]) {
      fake.failWith = failure
      await expect(gateway.listRunners()).rejects.toBe(failure)
    }

    expect(told.ended).toBe(0)
  })

  it('leaves what the gateway holds as it is', () => {
    const fake = new FakeGateway([aRunner()])
    const { gateway } = watched(fake)

    expect(gateway.runners).toBe(fake.runners)
    expect(gateway.calls).toBe(fake.calls)
  })
})
