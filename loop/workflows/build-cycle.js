export const meta = {
  name: 'build-cycle',
  description: 'Build a spec, check it with an independent verifier and reviewer, and fix confirmed blocking findings until the exit criteria hold',
  whenToUse: 'From /great:loop, once a spec with acceptance criteria exists. Args: { spec, base }',
  phases: [
    { title: 'Build', detail: 'the builder implements the spec' },
    { title: 'Check', detail: 'a new verifier and reviewer, in parallel' },
    { title: 'Fix', detail: 'the builder handles blocking findings' },
  ],
}

// Catches a stuck loop. It is not a target: the cycle ends on the exit criteria.
const MAX_FIX_ROUNDS = 15

const DIFF_FILE = '.tasks/in-progress/change.diff'

const text = { type: 'string', minLength: 1 }
const list = items => ({ type: 'array', items })
const object = properties => ({
  type: 'object',
  properties,
  required: Object.keys(properties),
  additionalProperties: false,
})

const GATE = object({
  command: text,
  passed: { type: 'boolean' },
  output: { type: 'string', description: 'The closing lines. Empty if it printed nothing' },
})

const GATES = {
  ...list(GATE),
  minItems: 1,
  description: 'Every quality gate, run on the final state of the tree',
}

const RECHECKED = {
  ...list(object({ id: text, resolved: { type: 'boolean' }, evidence: text })),
  description: 'One entry for each finding you were asked to recheck',
}

const BUILD_SCHEMA = object({
  blocked: { type: 'string', description: 'Why the spec cannot be met, or an empty string' },
  gates: list(GATE),
  changedFiles: {
    ...list(text),
    description: 'Project files you changed or created in this step, relative to the repository root',
  },
  responses: {
    ...list(object({ id: text, action: { enum: ['fixed', 'disputed'] }, evidence: text })),
    description: 'One entry for each finding you were given. evidence: the command and its output',
  },
  decisions: { ...list(text), description: 'Choices the spec left open, and anything uncertain' },
})

const VERIFY_SCHEMA = object({
  gates: GATES,
  rechecked: RECHECKED,
  findings: list(
    object({
      status: { enum: ['CONFIRMED', 'PLAUSIBLE'] },
      severity: { enum: ['CRITICAL', 'HIGH', 'MEDIUM', 'LOW'] },
      dimension: { enum: ['acceptance', 'correctness', 'regression', 'security', 'performance'] },
      scenario: text,
      expected: text,
      actual: text,
      repro: { ...list(text), description: 'Exact commands. Empty only when PLAUSIBLE' },
    }),
  ),
  notChecked: { ...list(text), description: 'Checks the change calls for that you could not run, and why' },
})

const REVIEW_SCHEMA = object({
  rechecked: RECHECKED,
  findings: list(
    object({
      level: { enum: ['BLOCK', 'WARN'] },
      dimension: { enum: ['structure', 'simplicity', 'experience', 'output', 'docs'] },
      location: { ...text, description: 'file:line' },
      problem: { ...text, description: 'The problem and its consequence' },
    }),
  ),
  summary: text,
})

function readArgs() {
  let input = args
  if (typeof input === 'string') {
    try {
      input = JSON.parse(input)
    } catch {
      input = { spec: input }
    }
  }
  const { spec, base = 'HEAD' } = input || {}
  if (typeof spec !== 'string' || !spec.trim()) {
    throw new Error('build-cycle needs args.spec: the path of a spec file, or the spec itself')
  }
  return { spec: spec.trim(), base }
}

const { spec, base } = readArgs()
const task = `Spec (a file path, or the spec itself): ${spec}\nBase commit: ${base}`

const saveDiff = `Last, save the whole change for the reviewer, who cannot run commands:
mkdir -p .tasks/in-progress
git diff --output=${DIFF_FILE} ${base} -- . ':(exclude).tasks' ':(exclude).claude/agent-memory'`

const changedFiles = new Set()
const decisions = []
const followUps = new Map()
let gates = []
let review = null
let notChecked = []
let open = []
let nextId = 1

const describe = finding => JSON.stringify(finding, null, 2)

const outcome = (status, fixRounds, extra = {}) => ({
  status,
  fixRounds,
  gates,
  open,
  followUps: [...followUps.values()],
  changedFiles: [...changedFiles],
  diffFile: DIFF_FILE,
  decisions,
  notChecked,
  reviewSummary: review ? review.summary : null,
  ...extra,
})

function recordBuild(result) {
  // The loop's own working files are not part of the change.
  result.changedFiles = result.changedFiles.filter(file => !/(^|\/)\.tasks\//.test(file))
  result.changedFiles.forEach(file => changedFiles.add(file))
  decisions.push(...result.decisions)
}

// What a checker is told. It never includes the builder's own account, except
// the evidence for a finding the builder disputes.
function checkPrompt(role, build) {
  const mine = open.filter(finding => finding.from === role)
  const lines = [
    task,
    `Diff against the base: ${DIFF_FILE}. New files are not in it; read them directly.`,
    `Files in the change: ${[...changedFiles].join(', ') || 'none reported'}`,
  ]
  if (!open.length) {
    lines.push('Check the whole change against the spec. There is nothing to recheck.')
    return lines.join('\n\n')
  }
  lines.push(
    `The change was checked before and has been fixed since. Limit new findings to what the fix touched: ${
      build.changedFiles.join(', ') || 'no files'
    }`,
  )
  lines.push(
    mine.length
      ? 'Recheck each of these earlier findings, and do not repeat them as new ones:'
      : 'You have no earlier findings to recheck.',
  )
  for (const { from, ...finding } of mine) {
    const response = build.responses.find(r => r.id === finding.id)
    lines.push(describe(finding))
    if (response && response.action === 'disputed') {
      lines.push(`The builder disputes ${finding.id}. Judge its evidence yourself:\n${response.evidence}`)
    }
  }
  return lines.join('\n\n')
}

const gateScenario = gate => `quality gate: ${gate.command}`

// A finding is closed only when its checker says so, or when it is a gate that
// now passes. Silence keeps it open.
const stillOpen = (role, result) =>
  open.filter(
    finding =>
      finding.from === role &&
      !result.rechecked.some(r => r.id === finding.id && r.resolved) &&
      !gates.some(gate => gate.passed && gateScenario(gate) === finding.scenario),
  )

function triage(role, findings, isBlocking) {
  const blocking = []
  for (const finding of findings) {
    if (isBlocking(finding)) {
      blocking.push({ id: `F${nextId++}`, from: role, ...finding })
    } else {
      followUps.set(JSON.stringify(finding), { from: role, ...finding })
    }
  }
  return blocking
}

phase('Build')
let build = await agent(`${task}\n\nImplement the spec.\n\n${saveDiff}`, {
  label: 'build',
  phase: 'Build',
  agentType: 'great:builder',
  schema: BUILD_SCHEMA,
})

for (let fixRounds = 0; ; fixRounds++) {
  if (!build) return outcome('incomplete', fixRounds, { reason: 'the builder returned nothing' })
  recordBuild(build)
  if (build.blocked.trim()) return outcome('blocked', fixRounds, { reason: build.blocked })

  phase('Check')
  const [verified, reviewed] = await parallel([
    () =>
      agent(checkPrompt('verifier', build), {
        label: `verify ${fixRounds + 1}`,
        phase: 'Check',
        agentType: 'great:verifier',
        schema: VERIFY_SCHEMA,
      }),
    () =>
      agent(checkPrompt('reviewer', build), {
        label: `review ${fixRounds + 1}`,
        phase: 'Check',
        agentType: 'great:reviewer',
        schema: REVIEW_SCHEMA,
      }),
  ])
  if (!verified || !reviewed) {
    const missing = verified ? 'reviewer' : 'verifier'
    return outcome('incomplete', fixRounds, { reason: `the ${missing} returned nothing` })
  }
  gates = verified.gates
  notChecked = verified.notChecked
  review = reviewed

  // CONFIRMED needs a reproduction, whatever the verifier called it.
  const findings = verified.findings.map(finding =>
    finding.status === 'CONFIRMED' && !finding.repro.length
      ? { ...finding, status: 'PLAUSIBLE' }
      : finding,
  )
  const failedGates = gates
    .filter(gate => !gate.passed)
    .map(gate => ({
      status: 'CONFIRMED',
      severity: 'HIGH',
      dimension: 'regression',
      scenario: gateScenario(gate),
      expected: 'the gate passes',
      actual: gate.output,
      repro: [gate.command],
    }))
  const unresolved = stillOpen('verifier', verified)
  const known = new Set(unresolved.map(finding => finding.scenario))

  open = [
    ...unresolved,
    ...stillOpen('reviewer', reviewed),
    ...triage(
      'verifier',
      [...failedGates.filter(gate => !known.has(gate.scenario)), ...findings],
      finding =>
        finding.status === 'CONFIRMED' && ['CRITICAL', 'HIGH'].includes(finding.severity),
    ),
    ...triage('reviewer', reviewed.findings, finding => finding.level === 'BLOCK'),
  ]

  if (!open.length) return outcome('passed', fixRounds)
  if (fixRounds === MAX_FIX_ROUNDS) return outcome('stuck', fixRounds)
  log(`${open.length} blocking: ${open.map(f => f.scenario || f.problem).join('; ')}`)

  phase('Fix')
  build = await agent(
    [
      task,
      'The spec has been implemented in the working tree. Checking it left these blocking findings. Handle each one.',
      ...open.map(({ from, ...finding }) => describe(finding)),
      saveDiff,
    ].join('\n\n'),
    {
      label: `fix ${fixRounds + 1}`,
      phase: 'Fix',
      agentType: 'great:builder',
      schema: BUILD_SCHEMA,
    },
  )
}
