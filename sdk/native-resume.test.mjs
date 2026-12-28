// 由 runtime.rs 的 isolated_native_resume_bridge 在全新临时 HOME 内运行，
// 只由本机 CLI 连接回环服务，并复制打包后的脚本目录以验证不依赖 node_modules。
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { accessSync, constants } from 'node:fs'
import { cp, mkdir, readFile, readdir, realpath, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { dirname, extname, join, relative, resolve, sep } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'

const root = await realpath(process.cwd())
assert.equal(root, await realpath(process.env.HOME), '测试必须在独立 HOME 下运行')
assert.equal(root, await realpath(process.env.TMPDIR), '测试必须在独立 TMPDIR 下运行')

const sourceSdk = dirname(fileURLToPath(import.meta.url))
const runtimeFiles = ['bridge.mjs', 'permissions.mjs', 'pi-approval.mjs', 'claude-hook.mjs']
const packageDir = join(root, 'package-sdk')
await mkdir(packageDir)
for (const name of runtimeFiles) await cp(join(sourceSdk, name), join(packageDir, name))
const packaged = (await readdir(packageDir)).sort()
assert.deepEqual(packaged, [...runtimeFiles].sort())
assert.ok(packaged.every(name => extname(name) === '.mjs'))
assert.ok(!packaged.some(name => ['node_modules', 'package.json', 'package-lock.json'].includes(name)))
const bridge = join(packageDir, 'bridge.mjs')

const basePath = process.env.PATH || '/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin'
function findCommand(name) {
  for (const dir of basePath.split(':')) {
    if (!dir) continue
    const path = resolve(dir, name)
    try {
      accessSync(path, constants.X_OK)
      return path
    } catch {}
  }
  throw new Error(`未找到本机命令：${name}`)
}
const binaries = { pi: findCommand('pi'), claude: findCommand('claude'), codex: findCommand('codex') }

const project = join(root, 'project')
const piDir = join(root, '.pi/agent')
const piSessions = join(piDir, 'sessions')
const claudeDir = join(root, '.claude')
const codexHome = join(root, '.codex')
await Promise.all([
  mkdir(project, { recursive: true }),
  mkdir(piSessions, { recursive: true }),
  mkdir(claudeDir, { recursive: true }),
  mkdir(codexHome, { recursive: true }),
])

const sessionRoots = { pi: piSessions, claude: claudeDir, codex: codexHome }
const missingSession = '00000000-0000-4000-8000-000000000000'
const sequence = `${process.pid}-${Date.now()}`
const marker = label => `DOGGY_TEST_${sequence}_${label}`

let replySeq = 0
const requests = []
const server = createServer(async (req, res) => {
  let raw = ''
  for await (const chunk of req) raw += chunk
  let body
  try {
    body = JSON.parse(raw)
  } catch {
    res.writeHead(400).end('{}')
    return
  }
  const reply = `MOCK_${sequence}_${++replySeq}`
  requests.push({ url: req.url, key: req.headers.authorization || req.headers['x-api-key'], body, reply })
  res.writeHead(200, { 'content-type': 'text/event-stream' })
  if (req.url.includes('/messages')) {
    const send = (type, args) => res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...args })}\n\n`)
    send('message_start', {
      message: {
        id: `msg_${replySeq}`, type: 'message', role: 'assistant', model: body.model || 'claude-sonnet-4-6',
        content: [], stop_reason: null,
        usage: { input_tokens: 10, cache_read_input_tokens: 0, cache_creation_input_tokens: 0, output_tokens: 0 },
      },
    })
    send('content_block_start', { index: 0, content_block: { type: 'text', text: '' } })
    send('content_block_delta', { index: 0, delta: { type: 'text_delta', text: reply } })
    send('content_block_stop', { index: 0 })
    send('message_delta', { delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 3 } })
    send('message_stop', {})
    res.end()
  } else if (req.url.includes('/chat/completions')) {
    res.write(`data: ${JSON.stringify({ id: `chat_${replySeq}`, model: 'mock-model', choices: [{ index: 0, delta: { role: 'assistant', content: reply }, finish_reason: null }] })}\n\n`)
    res.write(`data: ${JSON.stringify({ id: `chat_${replySeq}`, model: 'mock-model', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 10, completion_tokens: 3 } })}\n\n`)
    res.end('data: [DONE]\n\n')
  } else if (req.url.includes('/responses')) {
    const message = { type: 'message', id: `msg_${replySeq}`, role: 'assistant', content: [{ type: 'output_text', text: reply }] }
    res.write(`event: response.created\ndata: ${JSON.stringify({ type: 'response.created', response: { id: `resp_${replySeq}` } })}\n\n`)
    res.write(`event: response.output_item.done\ndata: ${JSON.stringify({ type: 'response.output_item.done', item: message, output_index: 0 })}\n\n`)
    res.write(`event: response.completed\ndata: ${JSON.stringify({ type: 'response.completed', response: { id: `resp_${replySeq}`, status: 'completed', output: [message], usage: { input_tokens: 10, input_tokens_details: { cached_tokens: 0 }, output_tokens: 3, total_tokens: 13 } } })}\n\n`)
    res.end()
  } else {
    res.writeHead(404).end('{}')
  }
})
await new Promise((resolve, reject) => {
  server.once('error', reject)
  server.listen(0, '127.0.0.1', resolve)
})
const origin = `http://127.0.0.1:${server.address().port}`

await writeFile(join(piDir, 'models.json'), JSON.stringify({ providers: { fixture: {
  api: 'openai-completions', baseUrl: origin, apiKey: 'test-key',
  models: [{ id: 'mock-model', input: ['text', 'image'], contextWindow: 64000 }],
} } }))
const piSettings = JSON.stringify({ defaultProvider: 'fixture', defaultModel: 'mock-model' })
await writeFile(join(piDir, 'settings.json'), piSettings)
await writeFile(join(piDir, 'auth.json'), '{}')
const piConfigBefore = {
  'models.json': await readFile(join(piDir, 'models.json'), 'utf8'),
  'settings.json': piSettings,
  'auth.json': '{}',
}
await writeFile(join(codexHome, 'config.toml'), `model = "mock-model"\nmodel_provider = "fixture"\n[model_providers.fixture]\nname = "fixture"\nbase_url = "${origin}/v1"\nenv_key = "CODEX_API_KEY"\nwire_api = "responses"\n`)

const active = new Set()
function spawnTracked(bin, args, options) {
  const child = spawn(bin, args, { ...options, detached: true, stdio: ['pipe', 'pipe', 'pipe'] })
  active.add(child)
  child.once('exit', () => active.delete(child))
  child.stderr?.resume()
  return child
}
function killGroup(child) {
  try {
    process.kill(-child.pid, 'SIGKILL')
  } catch {
    try { child.kill('SIGKILL') } catch {}
  }
}
async function finishChild(child, timeoutMs = 5000) {
  try { child.stdin.end() } catch {}
  const exited = await new Promise(resolve => {
    if (child.exitCode !== null || child.signalCode !== null) return resolve(true)
    const timer = setTimeout(() => resolve(false), timeoutMs)
    child.once('exit', () => { clearTimeout(timer); resolve(true) })
  })
  if (!exited) {
    killGroup(child)
    await new Promise(resolve => {
      if (child.exitCode !== null || child.signalCode !== null) return resolve()
      child.once('exit', resolve)
    })
  }
  return { exited, code: child.exitCode, signal: child.signalCode }
}
function providerEnv(extra = {}) {
  return { PATH: basePath, HOME: root, TMPDIR: root, LANG: process.env.LANG || 'en_US.UTF-8', ...extra }
}
async function listFiles(dir, suffix = '.jsonl') {
  const files = []
  async function walk(path) {
    let entries
    try {
      entries = await readdir(path, { withFileTypes: true })
    } catch {
      return
    }
    for (const entry of entries) {
      const full = join(path, entry.name)
      if (entry.isDirectory()) await walk(full)
      else if (entry.isFile() && entry.name.endsWith(suffix)) files.push(full)
    }
  }
  await walk(dir)
  return files.sort()
}
async function findSessionFile(provider, session) {
  const files = await listFiles(sessionRoots[provider])
  const match = files.find(file =>
    file.endsWith(`_${session}.jsonl`) || file.endsWith(`-${session}.jsonl`) || file.endsWith(`/${session}.jsonl`))
  assert.ok(match, `${provider} 未生成本地原生会话记录`)
  return match
}

async function createPiSession(prompt) {
  const child = spawnTracked(binaries.pi, [
    '--mode', 'rpc', '--agent-dir', piDir, '--offline',
    '--no-skills', '--no-prompt-templates', '--no-context-files', '--no-themes',
    '--no-approve', '--tools', 'read,write',
  ], {
    cwd: project,
    env: providerEnv({ PI_CODING_AGENT_DIR: piDir, PI_OFFLINE: '1' }),
  })
  let next = 0
  const pending = new Map()
  let settledResolve
  let sawAssistant = false
  createInterface({ input: child.stdout }).on('line', line => {
    let rec
    try { rec = JSON.parse(line) } catch { return }
    if (rec.type === 'response' && pending.has(rec.id)) {
      const resolveResponse = pending.get(rec.id)
      pending.delete(rec.id)
      resolveResponse(rec)
    }
    if (rec.type === 'message_end' && rec.message?.role === 'assistant') sawAssistant = true
    if (rec.type === 'agent_settled' && settledResolve) {
      const resolveSettled = settledResolve
      settledResolve = undefined
      resolveSettled(rec)
    }
  })
  const request = (command, timeoutMs = 15000) => new Promise((resolveRequest, reject) => {
    const id = `r${++next}`
    const timer = setTimeout(() => {
      pending.delete(id)
      reject(new Error('Pi RPC 超时'))
    }, timeoutMs)
    pending.set(id, rec => {
      clearTimeout(timer)
      resolveRequest(rec)
    })
    child.stdin.write(JSON.stringify({ ...command, id }) + '\n')
  })
  const state = await request({ type: 'get_state' })
  assert.ok(state.success && typeof state.data?.sessionId === 'string', 'Pi 未返回会话标识')
  const session = state.data.sessionId
  const settled = new Promise((resolveSettled, reject) => {
    const timer = setTimeout(() => reject(new Error('Pi agent_settled 超时')), 15000)
    settledResolve = rec => {
      clearTimeout(timer)
      resolveSettled(rec)
    }
  })
  const prompted = await request({ type: 'prompt', message: prompt })
  assert.ok(prompted.success, 'Pi 初始提问失败')
  await settled
  const stopped = await finishChild(child)
  assert.ok(stopped.exited, 'Pi 进程未在限时内退出')
  assert.equal(stopped.code, 0, 'Pi 进程退出码异常')
  assert.ok(sawAssistant, 'Pi 未产生助手消息')
  return session
}

async function createClaudeSession(prompt) {
  const child = spawnTracked(binaries.claude, [
    '--print', '--output-format', 'stream-json', '--verbose', '--input-format', 'stream-json',
    '--include-partial-messages', '--strict-mcp-config', '--disable-slash-commands',
    '--tools', 'Write', '--permission-mode', 'acceptEdits', '--model', 'claude-sonnet-4-6',
  ], {
    cwd: project,
    env: providerEnv({
      CLAUDE_CONFIG_DIR: claudeDir, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1',
      ANTHROPIC_BASE_URL: origin, ANTHROPIC_AUTH_TOKEN: 'test-key',
    }),
  })
  let session
  let resolveResult
  let rejectResult
  const result = new Promise((resolvePromise, reject) => {
    resolveResult = resolvePromise
    rejectResult = reject
  })
  const timer = setTimeout(() => rejectResult(new Error('Claude 初始会话超时')), 15000)
  createInterface({ input: child.stdout }).on('line', line => {
    let rec
    try { rec = JSON.parse(line) } catch { return }
    if (rec.type === 'system' && rec.subtype === 'init' && typeof rec.session_id === 'string') session = rec.session_id
    if (rec.type === 'control_request') {
      try {
        child.stdin.write(JSON.stringify({
          type: 'control_response',
          response: { subtype: 'success', request_id: rec.request_id, response: { behavior: 'deny', message: '未启用工具' } },
        }) + '\n')
      } catch {}
    }
    if (rec.type === 'result') resolveResult(rec)
  })
  child.once('exit', () => rejectResult(new Error('Claude 初始会话提前退出')))
  child.stdin.write(JSON.stringify({
    type: 'user', message: { role: 'user', content: [{ type: 'text', text: prompt }] },
    parent_tool_use_id: null, client_composed: true,
  }) + '\n')
  let rec
  try {
    rec = await result
  } finally {
    clearTimeout(timer)
  }
  assert.ok(!rec.is_error && rec.subtype === 'success', 'Claude 初始会话失败')
  assert.ok(typeof session === 'string' && session.length > 0, 'Claude 未返回会话标识')
  const stopped = await finishChild(child)
  assert.ok(stopped.exited, 'Claude 进程未在限时内退出')
  assert.equal(stopped.code, 0, 'Claude 进程退出码异常')
  return session
}

async function createCodexSession(prompt) {
  const child = spawnTracked(binaries.codex, ['app-server'], {
    cwd: project,
    env: providerEnv({ CODEX_HOME: codexHome, CODEX_API_KEY: 'test-key' }),
  })
  let next = 0
  const pending = new Map()
  const notifications = []
  let notify = null
  createInterface({ input: child.stdout }).on('line', line => {
    let msg
    try { msg = JSON.parse(line) } catch { return }
    if (msg.id != null && pending.has(msg.id)) {
      const resolveCall = pending.get(msg.id)
      pending.delete(msg.id)
      resolveCall(msg)
    } else if (msg.id != null && msg.method) {
      try {
        child.stdin.write(JSON.stringify({ id: msg.id, error: { code: -32000, message: '未启用工具' } }) + '\n')
      } catch {}
    } else if (msg.method) {
      notifications.push(msg)
      notify?.()
    }
  })
  const rpc = (method, params) => new Promise((resolveCall, reject) => {
    const id = ++next
    const timer = setTimeout(() => {
      pending.delete(id)
      reject(new Error(`Codex ${method} 超时`))
    }, 15000)
    pending.set(id, msg => {
      clearTimeout(timer)
      resolveCall(msg)
    })
    child.stdin.write(JSON.stringify({ id, method, params }) + '\n')
  })
  const initialized = await rpc('initialize', { clientInfo: { name: 'doggy-toolbox-test', version: '0.1.0' } })
  assert.ok(initialized.result, 'Codex 初始化失败')
  child.stdin.write(JSON.stringify({ method: 'initialized' }) + '\n')
  const started = await rpc('thread/start', {
    cwd: project,
    approvalPolicy: 'on-request',
    approvalsReviewer: 'user',
    sandbox: 'workspace-write',
    model: 'mock-model',
    config: {
      project_doc_max_bytes: 0,
      web_search: 'disabled',
      show_raw_agent_reasoning: false,
      mcp_servers: {},
      features: {
        shell_tool: true, unified_exec: true, view_image: false, browser_use: false,
        computer_use: false, in_app_browser: false, apps: false, multi_agent: false,
        multi_agent_v2: false, goals: false, hooks: false, plugins: false, skill_search: false,
        tool_suggest: false, send_async_message: false, skip_host_skill_discovery: true, shell_snapshot: false,
      },
    },
  })
  const session = started.result?.thread?.id
  assert.ok(typeof session === 'string' && session.length > 0, 'Codex 未返回会话标识')
  const startedTurn = await rpc('turn/start', {
    threadId: session,
    input: [{ type: 'text', text: prompt }],
  })
  assert.ok(startedTurn.result, 'Codex 初始提问失败')
  await new Promise((resolveTurn, reject) => {
    const timer = setTimeout(() => {
      notify = null
      reject(new Error('Codex 初始回合超时'))
    }, 15000)
    const check = () => {
      const completed = notifications.find(msg =>
        msg.method === 'turn/completed' && msg.params?.threadId === session)
      if (!completed) return
      clearTimeout(timer)
      notify = null
      if (completed.params?.turn?.status !== 'completed') reject(new Error('Codex 初始回合失败'))
      else resolveTurn(completed)
    }
    notify = check
    check()
  })
  const stopped = await finishChild(child)
  assert.ok(stopped.exited, 'Codex 进程未在限时内退出')
  assert.equal(stopped.code, 0, 'Codex 进程退出码异常')
  return session
}

const createSession = { pi: createPiSession, claude: createClaudeSession, codex: createCodexSession }

let sandboxSeq = 0
async function runBridge(provider, prompt, session = '') {
  const sandbox = join(root, `sandbox-${++sandboxSeq}`)
  await mkdir(sandbox)
  const request = {
    provider,
    model: provider === 'claude' ? 'claude-sonnet-4-6' : provider === 'codex' ? 'mock-model' : '',
    prompt, effort: '', images: [], tools: false, project: true, sandbox, resume: session,
    agentPath: binaries[provider],
    ...(provider === 'codex'
      ? { codex: { provider: 'fixture', baseUrl: `${origin}/v1`, key: 'test-key', model: 'mock-model' } }
      : {}),
  }
  const child = spawnTracked(process.execPath, [bridge], {
    cwd: project,
    env: providerEnv({ ANTHROPIC_BASE_URL: origin, ANTHROPIC_AUTH_TOKEN: 'test-key' }),
  })
  const events = []
  const final = new Promise((resolveFinal, reject) => {
    const timer = setTimeout(() => reject(new Error(`${provider} 桥接超时`)), 20000)
    let settled = false
    const finish = event => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      resolveFinal(event)
    }
    createInterface({ input: child.stdout }).on('line', line => {
      let event
      try { event = JSON.parse(line) } catch { return }
      events.push(event)
      if (event.type === 'done' || event.type === 'error') finish(event)
    })
    child.once('exit', () => finish({ type: 'exit' }))
  })
  child.stdin.write(JSON.stringify(request) + '\n')
  let outcome
  try {
    outcome = await final
  } catch (error) {
    killGroup(child)
    await finishChild(child)
    throw error
  }
  const stopped = await finishChild(child)
  assert.ok(stopped.exited, `${provider} 桥接进程未在限时内退出`)
  return { events, final: outcome, exit: stopped }
}

function toolNames(request) {
  const tools = request.body?.tools
  return Array.isArray(tools) ? tools.map(tool => tool.name || tool.function?.name || tool.type) : []
}
function assertInitialToolGrant(provider, reqs) {
  assert.ok(reqs.length > 0, `${provider} 初始会话未发出模型请求`)
  const names = toolNames(reqs[0])
  if (provider === 'pi') assert.ok(names.length > 0, 'Pi 初始会话未启用原工具')
  else if (provider === 'claude') assert.ok(names.includes('Write'), 'Claude 初始会话未启用 Write')
  else assert.ok(names.some(name => name !== 'message_user'), 'Codex 初始会话未启用 shell 工具')
}
function assertDefaultToolsOff(provider, reqs, events) {
  assert.ok(reqs.length > 0, `${provider} 未发出模型请求`)
  for (const request of reqs) {
    const names = toolNames(request)
    if (provider === 'codex') {
      assert.ok(names.every(name => name === 'message_user'), 'Codex 默认仍暴露工具')
    } else {
      assert.equal(names.length, 0, `${provider} 默认仍暴露工具`)
    }
  }
  assert.ok(!events.some(event => event.type === 'approval' || event.type === 'tool'), `${provider} 默认出现审批或工具事件`)
}
function lastClaudePermissionMode(text) {
  let mode
  for (const line of text.split('\n')) {
    if (!line.trim()) continue
    let rec
    try { rec = JSON.parse(line) } catch { continue }
    if (rec.type === 'user' && typeof rec.permissionMode === 'string') mode = rec.permissionMode
  }
  return mode
}
function lastCodexTurnContext(text) {
  let context
  for (const line of text.split('\n')) {
    if (!line.trim()) continue
    let rec
    try { rec = JSON.parse(line) } catch { continue }
    if (rec.type === 'turn_context' && rec.payload) context = rec.payload
  }
  return context
}

let failure
try {
  for (const provider of ['pi', 'claude', 'codex']) {
    requests.length = 0
    const initialPrompt = marker(`${provider}-initial`)
    const session = await createSession[provider](initialPrompt)
    const initialRequests = [...requests]
    assertInitialToolGrant(provider, initialRequests)
    const initialTools = toolNames(initialRequests[0])
    const sessionFile = await findSessionFile(provider, session)
    if (provider === 'pi') {
      const rel = relative(piSessions, sessionFile).split(sep)
      assert.equal(rel.length, 2, `Pi 会话未落在默认项目子目录：${rel.join('/')}`)
      assert.match(rel[0], /^--.+--$/, 'Pi 会话目录不是默认的项目编码目录')
    }
    const initialText = await readFile(sessionFile, 'utf8')
    assert.ok(initialText.includes(initialPrompt), `${provider} 初始会话未写原生日志`)
    assert.ok(initialText.includes(initialRequests[0].reply), `${provider} 初始回答未写原生日志`)
    const filesAfterCreate = await listFiles(sessionRoots[provider])

    requests.length = 0
    const normalPrompt = marker(`${provider}-normal`)
    const normal = await runBridge(provider, normalPrompt, '')
    assert.equal(normal.final.type, 'done', `${provider} 普通对话失败`)
    assert.equal(normal.exit.code, 0, `${provider} 普通对话退出码异常`)
    assertDefaultToolsOff(provider, requests, normal.events)
    const normalTools = [...new Set(requests.flatMap(request => toolNames(request)))]
    assert.deepEqual(await listFiles(sessionRoots[provider]), filesAfterCreate, `${provider} 普通对话写入了原生日志`)

    requests.length = 0
    const followPrompt = marker(`${provider}-follow`)
    const resumed = await runBridge(provider, followPrompt, session)
    assert.equal(resumed.final.type, 'done', `${provider} 原生续聊失败`)
    assert.equal(resumed.exit.code, 0, `${provider} 原生续聊退出码异常`)
    assert.equal(resumed.events.find(event => event.type === 'session')?.text, session, `${provider} 续聊会话标识不一致`)
    assertDefaultToolsOff(provider, requests, resumed.events)
    const resumeTools = [...new Set(requests.flatMap(request => toolNames(request)))]
    const resumeRequests = requests.length
    const resumeReply = requests.at(-1).reply
    const filesAfterResume = await listFiles(sessionRoots[provider])
    assert.deepEqual(filesAfterResume, filesAfterCreate, `${provider} 续聊新建了会话记录`)
    const resumedText = await readFile(sessionFile, 'utf8')
    assert.ok(resumedText.length > initialText.length, `${provider} 原生日志未增长`)
    assert.ok(!initialText.includes(followPrompt) && resumedText.includes(followPrompt), `${provider} 原生日志未追加提问`)
    assert.ok(!initialText.includes(resumeReply) && resumedText.includes(resumeReply), `${provider} 原生日志未追加回答`)

    let permissionSummary = '权限=无原生记录'
    if (provider === 'claude') {
      const initialMode = lastClaudePermissionMode(initialText)
      const resumedMode = lastClaudePermissionMode(resumedText)
      assert.ok(initialMode && initialMode !== 'dontAsk', 'Claude 初始会话未保留原权限模式')
      assert.equal(resumedMode, 'dontAsk', 'Claude 续聊沿用了原权限模式')
      permissionSummary = `权限=${initialMode}->${resumedMode}`
    }
    if (provider === 'codex') {
      const initialContext = lastCodexTurnContext(initialText)
      const resumedContext = lastCodexTurnContext(resumedText)
      assert.ok(initialContext?.approval_policy === 'on-request' && initialContext?.sandbox_policy?.type === 'workspace-write',
        'Codex 初始会话权限状态异常')
      assert.ok(resumedContext?.approval_policy === 'never' && resumedContext?.sandbox_policy?.type === 'read-only',
        'Codex 续聊沿用了原权限状态')
      permissionSummary = `权限=${initialContext.approval_policy}/${initialContext.sandbox_policy.type}->${resumedContext.approval_policy}/${resumedContext.sandbox_policy.type}`
    }

    requests.length = 0
    const missing = await runBridge(provider, marker(`${provider}-missing`), missingSession)
    assert.equal(missing.final.type, 'error', `${provider} 缺失会话未报错`)
    assert.match(missing.final.text, /未找到原生/)
    assert.equal(missing.exit.code, 1, `${provider} 缺失会话退出码异常`)
    assert.ok(!missing.events.some(event => event.type === 'session'), `${provider} 缺失会话仍返回会话标识`)
    assert.equal(requests.length, 0, `${provider} 缺失会话仍请求模型`)
    const filesAfterMissing = await listFiles(sessionRoots[provider])
    assert.deepEqual(filesAfterMissing, filesAfterResume, `${provider} 缺失会话新建了记录`)
    console.log([
      `${provider}:`,
      `初始工具=[${initialTools.join(',')}]`,
      `普通工具=[${normalTools.join(',')}]`,
      `续聊工具=[${resumeTools.join(',')}]`,
      `续聊请求=${resumeRequests}`,
      `日志增长=${resumedText.length - initialText.length}B`,
      `日志文件=${filesAfterResume.length}`,
      `${permissionSummary}`,
      `缺失退出=${missing.exit.code}`,
      `缺失新建=${filesAfterMissing.length - filesAfterResume.length}`,
    ].join(' '))
  }
  for (const [name, text] of Object.entries(piConfigBefore)) {
    assert.equal(await readFile(join(piDir, name), 'utf8'), text, `Pi 真实配置 ${name} 被改写`)
  }
  // models-store.json 是本测试直接启动 pi CLI 生成的模型缓存，不属于桥接写入。
  assert.deepEqual((await readdir(piDir)).sort(), ['auth.json', 'models-store.json', 'models.json', 'sessions', 'settings.json'],
    'Pi 真实配置目录出现意外文件')
  // 续聊进程异常退出但并非会话缺失时，不能一概报成记录找不到。
  const corruptId = `corrupt-${sequence}`
  const corruptDir = join(piSessions, '--corrupt-project--')
  const corruptFile = join(corruptDir, `2026-01-01T00-00-00-000Z_${corruptId}.jsonl`)
  await mkdir(corruptDir, { recursive: true })
  await writeFile(corruptFile, 'not-a-pi-session\n')
  requests.length = 0
  const corrupt = await runBridge('pi', marker('pi-corrupt'), corruptId)
  assert.equal(corrupt.final.type, 'error', '损坏会话未报错')
  assert.match(corrupt.final.text, /Pi 进程提前退出/)
  assert.doesNotMatch(corrupt.final.text, /未找到原生/)
  assert.equal(corrupt.exit.code, 1, '损坏会话退出码异常')
  assert.equal(requests.length, 0, '损坏会话仍请求模型')
  assert.equal(await readFile(corruptFile, 'utf8'), 'not-a-pi-session\n', '损坏会话被改写')
  // settings.json 的 sessionDir 与导入规则保持一致，续聊能定位到该目录里的会话。
  const customSessions = join(root, 'custom-pi-sessions')
  const customSettings = JSON.stringify({ defaultProvider: 'fixture', defaultModel: 'mock-model', sessionDir: customSessions })
  await writeFile(join(piDir, 'settings.json'), customSettings)
  requests.length = 0
  const customPrompt = marker('pi-custom-initial')
  const customId = await createPiSession(customPrompt)
  const customFiles = await listFiles(customSessions)
  assert.equal(customFiles.length, 1, 'settings.json 的 sessionDir 未生效')
  const customFile = customFiles[0]
  assert.ok(customFile.endsWith(`_${customId}.jsonl`), '自定义 sessionDir 会话文件名异常')
  const customBefore = await readFile(customFile, 'utf8')
  requests.length = 0
  const customResumed = await runBridge('pi', marker('pi-custom-follow'), customId)
  assert.equal(customResumed.final.type, 'done', 'settings.json sessionDir 续聊失败')
  assert.equal(customResumed.events.find(event => event.type === 'session')?.text, customId, '自定义 sessionDir 续聊会话标识不一致')
  const customAfter = await readFile(customFile, 'utf8')
  assert.ok(customAfter.length > customBefore.length && customAfter.includes(marker('pi-custom-follow')), '自定义 sessionDir 日志未追加')
  assert.deepEqual(await listFiles(customSessions), customFiles, '自定义 sessionDir 续聊新建了会话记录')
  console.log('pi corrupt resume:', corrupt.final.text, '| settings sessionDir:', customId)
  console.log('native resume isolated loopback: all checks passed')
} catch (error) {
  failure = error
} finally {
  const remaining = [...active]
  for (const child of remaining) killGroup(child)
  await Promise.all(remaining.map(child => new Promise(resolveDone => {
    if (child.exitCode !== null || child.signalCode !== null) return resolveDone()
    const timer = setTimeout(resolveDone, 2000)
    child.once('exit', () => { clearTimeout(timer); resolveDone() })
  })))
  await new Promise(resolveClose => server.close(() => resolveClose()))
}
if (failure) {
  console.error(`native-resume 测试失败：${failure.message}`)
  process.exitCode = 1
}
