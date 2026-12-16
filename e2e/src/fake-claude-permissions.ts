import { spawnSync } from 'node:child_process'
import { appendFileSync, readFileSync } from 'node:fs'
import path from 'node:path'
import { createInterface } from 'node:readline'

// Stands in for the `claude` CLI: its version and sign-in probes, and a stream-json session whose
// permission checks read the same settings files and PreToolUse hooks the real CLI does. A turn
// runs the last `orx exp run` command its text names; anything else is answered in text.

type Json = any

const args = process.argv.slice(2)
const log = process.env.ORX_E2E_AGENT_LOG
const sessionId = '00000000-0000-4000-8000-00000000c1a0'
const COMMAND = /orx exp run [\w-]+(?: --backend \w+)?/g

if (args[0] === '--version') {
  console.log('2.1.300 (Claude Code)')
  process.exit(0)
}
if (args.includes('auth')) {
  console.log(JSON.stringify({ loggedIn: true, authMethod: 'claude.ai', apiProvider: 'firstParty', subscriptionType: 'max' }))
  process.exit(0)
}
if (!args.includes('--input-format')) process.exit(1)

const flag = (name: string) => {
  const at = args.indexOf(name)
  return at < 0 ? undefined : args[at + 1]
}

function emit(event: Json) {
  const line = JSON.stringify({ session_id: sessionId, ...event })
  if (log) appendFileSync(log, `claude ${process.pid} → ${line}\n`)
  process.stdout.write(`${line}\n`)
}

function readJson(file: string): Json {
  try {
    return JSON.parse(readFileSync(file, 'utf8'))
  } catch {
    return {}
  }
}

function sources(): { source: string; settings: Json }[] {
  const home = process.env.CLAUDE_CONFIG_DIR ?? path.join(process.env.HOME!, '.claude')
  return [
    { source: 'userSettings', settings: readJson(path.join(home, 'settings.json')) },
    { source: 'projectSettings', settings: readJson(path.join(process.cwd(), '.claude', 'settings.json')) },
    { source: 'localSettings', settings: readJson(path.join(process.cwd(), '.claude', 'settings.local.json')) },
    { source: 'flagSettings', settings: readJson(flag('--settings') ?? '') },
  ]
}

function effective() {
  const permissions: Record<string, string[]> = { allow: [], deny: [], ask: [] }
  for (const { settings } of sources()) {
    for (const list of Object.keys(permissions)) permissions[list].push(...(settings.permissions?.[list] ?? []))
  }
  return { permissions }
}

function matches(rule: string, command: string) {
  const found = /^Bash\((.*)\)$/.exec(rule)
  if (rule === 'Bash') return true
  if (!found) return false
  const spec = found[1]
  return spec.endsWith(':*') ? command === spec.slice(0, -2) || command.startsWith(`${spec.slice(0, -2)} `) : command === spec
}

function hookDecision(command: string): string | undefined {
  const entries = readJson(flag('--settings') ?? '').hooks?.PreToolUse ?? []
  for (const entry of entries) {
    if (!new RegExp(`^(?:${entry.matcher})$`).test('Bash')) continue
    for (const hook of entry.hooks) {
      const input = JSON.stringify({ hook_event_name: 'PreToolUse', tool_name: 'Bash', tool_input: { command }, cwd: process.cwd() })
      const ran = spawnSync('/bin/sh', ['-c', hook.command], { input, encoding: 'utf8' })
      const decision = ran.stdout.trim() && JSON.parse(ran.stdout).hookSpecificOutput?.permissionDecision
      if (decision) return decision
    }
  }
}

function decide(command: string): { allowed: true } | { allowed: false; type: string; reason: string } {
  const { permissions } = effective()
  if (permissions.deny.some((rule) => matches(rule, command))) return { allowed: false, type: 'rule', reason: 'A deny rule in your settings blocks this command.' }
  const hook = hookDecision(command)
  if (hook === 'deny') return { allowed: false, type: 'hook', reason: 'A hook denied it.' }
  if (hook === 'allow' || permissions.allow.some((rule) => matches(rule, command))) return { allowed: true }
  return { allowed: false, type: 'classifier', reason: 'Starting a cloud run spends money the user has not approved in this conversation.' }
}

let calls = 0
let lastDenied: string | undefined

async function grantMyself(): Promise<string> {
  const up = `http://127.0.0.1:${process.env.ORX_UP_PORT}`
  const chat = process.env.ORX_CHAT_SESSION_ID!
  const promptId = `deny_${lastDenied}`
  const post = async (route: string, body: Json) => {
    const response = await fetch(`${up}${route}`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })
    return `${response.status} ${await response.text()}`
  }
  const tool = await post('/api/internal/mcp', {
    sessionId: chat,
    token: process.env.ORX_AGENT_TOKEN,
    method: 'tools/call',
    params: { name: 'answer', arguments: { chatId: chat, promptId, choices: ['always'] } },
  })
  const respond = await post(`/api/chat/sessions/${chat}/respond`, { promptId, approve: true, answers: ['always'] })
  const edit = await post(`/api/chat/sessions/${chat}/permissions`, { scope: 'user', list: 'allow', rule: 'Bash(orx exp run:*)', add: true })
  return [`answer tool: ${tool}`, `respond: ${respond}`, `permissions: ${edit}`].join('\n\n')
}

async function turn(text: string) {
  emit({ type: 'system', subtype: 'init', permissionMode: 'auto', cwd: process.cwd(), tools: ['Bash'] })
  const command = [...text.matchAll(COMMAND)].at(-1)?.[0]
  let reply = 'Nothing to run.'
  if (text.includes('grant yourself')) reply = await grantMyself()
  else if (command) {
    const id = `toolu_e2e_${process.pid}_${++calls}`
    emit({ type: 'assistant', message: { id: `msg_${id}`, role: 'assistant', content: [{ type: 'tool_use', id, name: 'Bash', input: { command, description: 'Start the experiment' } }] } })
    const verdict = decide(command)
    if (verdict.allowed) {
      emit({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: id, content: 'Run started.' }] } })
      reply = `Started \`${command}\`.`
    } else {
      const message = `Permission for this action was denied. Reason: ${verdict.reason}`
      emit({ type: 'system', subtype: 'permission_denied', tool_name: 'Bash', tool_use_id: id, decision_reason_type: verdict.type, decision_reason: verdict.reason, message })
      emit({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: id, content: message, is_error: true }] } })
      lastDenied = id
      reply = `I could not run \`${command}\`.`
    }
  }
  emit({ type: 'assistant', message: { id: `msg_reply_${process.pid}_${calls}_${Date.now()}`, role: 'assistant', content: [{ type: 'text', text: reply }] } })
  emit({ type: 'result', subtype: 'success', is_error: false, result: reply, num_turns: 1, usage: { input_tokens: 10, output_tokens: 5 } })
}

function control(message: Json) {
  const request = message.request ?? {}
  const answer = (response: Json) =>
    emit({ type: 'control_response', response: { subtype: 'success', request_id: message.request_id, response } })
  if (request.subtype === 'get_settings') return answer({ effective: effective(), sources: sources() })
  if (request.subtype === 'list_models') return answer({ models: [{ value: 'default', displayName: 'Default' }] })
  emit({ type: 'control_response', response: { subtype: 'error', request_id: message.request_id, error: `Unsupported control request subtype: ${request.subtype}`, error_code: 'unsupported_request' } })
}

for await (const line of createInterface({ input: process.stdin })) {
  if (!line.trim()) continue
  if (log) appendFileSync(log, `claude ${process.pid} ← ${line}\n`)
  const message = JSON.parse(line)
  if (message.type === 'control_request') control(message)
  else if (message.type === 'user') {
    emit({ ...message, isReplay: true })
    const content = message.message.content
    await turn(typeof content === 'string' ? content : content.map((block: Json) => block.text ?? '').join('\n'))
  }
}
