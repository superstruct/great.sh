// Runs loop/workflows/build-cycle.js with scripted agents, the way the workflow
// runtime does: `meta` is a literal and the rest is an async function body.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'

const source = readFileSync(new URL('../../loop/workflows/build-cycle.js', import.meta.url), 'utf8')
const body = source.replace(/^export const meta =/, 'const meta =')
const AsyncFunction = (async () => {}).constructor
const script = new AsyncFunction('agent', 'parallel', 'phase', 'log', 'args', body)

const gate = passed => ({ command: 'run-tests', passed, output: passed ? 'ok' : '1 failed' })
const built = (extra = {}) => ({
  blocked: '',
  gates: [gate(true)],
  changedFiles: ['a.txt'],
  responses: [],
  decisions: [],
  ...extra,
})
const verified = (extra = {}) => ({
  gates: [gate(true)],
  rechecked: [],
  findings: [],
  notChecked: ['no second platform'],
  ...extra,
})
const reviewed = (extra = {}) => ({ rechecked: [], findings: [], summary: 'fine', ...extra })
const bug = (extra = {}) => ({
  status: 'CONFIRMED',
  severity: 'HIGH',
  dimension: 'correctness',
  scenario: 'empty input',
  expected: 'an error',
  actual: 'a crash',
  repro: ['run ""'],
  ...extra,
})
const block = { level: 'BLOCK', dimension: 'docs', location: 'a.txt:1', problem: 'wrong flag' }
const resolved = (...ids) => ids.map(id => ({ id, resolved: true, evidence: 'reran it' }))

// Each role answers from its own queue; the last answer repeats.
async function run(queues, args = { spec: 'spec.md', base: 'abc123' }) {
  const calls = []
  const agent = async (prompt, opts) => {
    const role = opts.agentType.replace('great:', '')
    calls.push({ role, prompt, ...opts })
    const queue = queues[role]
    return queue.length > 1 ? queue.shift() : queue[0]
  }
  const parallel = thunks => Promise.all(thunks.map(thunk => thunk().catch(() => null)))
  const result = await script(agent, parallel, () => {}, () => {}, args)
  return { result, calls, roles: calls.map(call => call.role).join(' ') }
}

test('passes at once when nothing blocks, and keeps the rest as follow-ups', async () => {
  const { result, roles, calls } = await run({
    builder: [built({ decisions: ['SECRET-RATIONALE'] })],
    verifier: [verified({ findings: [bug({ severity: 'LOW' }), bug({ status: 'PLAUSIBLE' })] })],
    reviewer: [reviewed({ findings: [{ ...block, level: 'WARN' }] })],
  })
  assert.equal(result.status, 'passed')
  assert.equal(result.fixRounds, 0)
  assert.equal(roles, 'builder verifier reviewer')
  assert.equal(result.followUps.length, 3)
  assert.deepEqual(result.gates, [gate(true)])
  assert.deepEqual(result.notChecked, ['no second platform'])
  for (const { role, prompt } of calls) {
    assert.match(prompt, /spec\.md/)
    assert.match(prompt, /abc123/)
    if (role !== 'builder') assert.doesNotMatch(prompt, /SECRET-RATIONALE/)
  }
})

test('sends blocking findings back and rechecks only those and the fix', async () => {
  const { result, calls, roles } = await run({
    builder: [built(), built({ changedFiles: ['b.txt', '.tasks/in-progress/change.diff'] })],
    verifier: [verified({ findings: [bug()] }), verified({ rechecked: resolved('F1') })],
    reviewer: [reviewed({ findings: [block] }), reviewed({ rechecked: resolved('F2') })],
  })
  assert.equal(result.status, 'passed')
  assert.equal(result.fixRounds, 1)
  assert.equal(roles, 'builder verifier reviewer builder verifier reviewer')
  assert.match(calls[3].prompt, /empty input/)
  assert.match(calls[3].prompt, /wrong flag/)
  assert.match(calls[4].prompt, /Limit new findings to what the fix touched: b\.txt/)
  assert.match(calls[4].prompt, /empty input/)
  assert.doesNotMatch(calls[4].prompt, /wrong flag/)
  assert.deepEqual(result.changedFiles, ['a.txt', 'b.txt'])
})

test('a finding the checker does not mention again stays open', async () => {
  const { result } = await run({
    builder: [built()],
    verifier: [verified({ findings: [bug()] }), verified(), verified({ rechecked: resolved('F1') })],
    reviewer: [reviewed()],
  })
  assert.equal(result.status, 'passed')
  assert.equal(result.fixRounds, 2)
})

test('passes on the evidence for a disputed finding', async () => {
  const { calls } = await run({
    builder: [
      built(),
      built({ responses: [{ id: 'F1', action: 'disputed', evidence: 'run "" printed: error' }] }),
    ],
    verifier: [verified({ findings: [bug()] }), verified({ rechecked: resolved('F1') })],
    reviewer: [reviewed()],
  })
  assert.match(calls[4].prompt, /disputes F1.*\nrun "" printed: error/)
})

test('a failing gate blocks whatever the findings say', async () => {
  const { result, calls } = await run({
    builder: [built()],
    verifier: [verified({ gates: [gate(false)] }), verified()],
    reviewer: [reviewed()],
  })
  assert.equal(result.status, 'passed')
  assert.equal(result.fixRounds, 1)
  assert.match(calls[3].prompt, /quality gate: run-tests/)
})

test('CONFIRMED without a reproduction does not block', async () => {
  const { result } = await run({
    builder: [built()],
    verifier: [verified({ findings: [bug({ repro: [] })] })],
    reviewer: [reviewed()],
  })
  assert.equal(result.status, 'passed')
  assert.equal(result.followUps[0].status, 'PLAUSIBLE')
})

test('stops at the ceiling with the open findings', async () => {
  const { result, calls } = await run({
    builder: [built()],
    verifier: [verified({ findings: [bug()] }), verified({ gates: [gate(false)] })],
    reviewer: [reviewed()],
  })
  assert.equal(result.status, 'stuck')
  assert.equal(result.fixRounds, 15)
  assert.deepEqual(result.open.map(finding => finding.id), ['F1', 'F2'])
  assert.equal(calls.filter(call => call.role === 'builder').length, 16)
})

test('never passes without a verdict from both checkers', async () => {
  for (const role of ['builder', 'verifier', 'reviewer']) {
    const queues = { builder: [built()], verifier: [verified()], reviewer: [reviewed()] }
    const { result } = await run({ ...queues, [role]: [null] })
    assert.equal(result.status, 'incomplete')
    assert.match(result.reason, new RegExp(role))
  }
})

test('reports a spec that cannot be met', async () => {
  const { result, roles } = await run({ builder: [built({ blocked: 'contradiction' })] })
  assert.equal(result.status, 'blocked')
  assert.equal(result.reason, 'contradiction')
  assert.equal(roles, 'builder')
})

test('accepts args as an object, JSON text or a bare spec', async () => {
  const queues = () => ({ builder: [built()], verifier: [verified()], reviewer: [reviewed()] })
  const promptFor = async args => (await run(queues(), args)).calls[0].prompt
  assert.match(await promptFor('{"spec":"s.md","base":"b1"}'), /s\.md\nBase commit: b1/)
  assert.match(await promptFor('s.md'), /s\.md\nBase commit: HEAD/)
  for (const bad of [undefined, {}, '', { spec: ' ' }]) {
    await assert.rejects(run(queues(), bad === undefined ? null : bad), /args\.spec/)
  }
})
