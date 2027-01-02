// 一次请求一个进程。标准输出仅写协议，提示和对话通过 stdin 传递。
import { spawn } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { accessSync, constants, realpathSync } from 'node:fs'
import { copyFile, mkdir, mkdtemp, readdir, readFile, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { homedir } from 'node:os'
import { dirname, isAbsolute, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { approvals, approvedServers, approveTool, finishChange } from './permissions.mjs'

class BridgeError extends Error {}
const send = (type, text = '') => process.stdout.write(JSON.stringify({ type, text }) + '\n')
// 隐藏的思考和工具参数也属于真实进展，只报活动信号，不传内容或定时伪造心跳。
let lastActivity = -Infinity
function activity() {
  const now = performance.now()
  if (now - lastActivity < 1000) return
  lastActivity = now
  send('activity')
}
// 思考摘录只报最近一段文本给当前轮的状态行，节流上报；不写历史，也不拼进回答。
const EXCERPT_MAX = 120
let excerpt = [], excerptAt = -Infinity
function thinkingExcerpt(delta) {
  if (typeof delta !== 'string' || !delta) return
  for (const char of delta) excerpt.push(char)
  if (excerpt.length > EXCERPT_MAX) excerpt = excerpt.slice(-EXCERPT_MAX)
  const now = performance.now()
  if (now - excerptAt < 500) return
  excerptAt = now
  const text = excerpt.join('').replace(/\s+/g, ' ').trim()
  if (text) send('thinking_excerpt', text)
}
const clearExcerpt = () => { excerpt = []; excerptAt = -Infinity }
const controller = new AbortController()
const { ask, reply } = approvals(controller.signal, send)
let answered = false
function delta(text) {
  if (!text) return
  if (!answered && text.trim()) {
    answered = true
    send('step', '收到正文')
  }
  send('delta', text)
}
const count = n => Number.isSafeInteger(n) && n >= 0
function sum(values) {
  if (values.length && values.every(count)) return values.reduce((a, b) => a + b, 0)
}
// 一次桥接只服务一轮。MCP 只计本轮批准启用的服务，不代表连接成功。
// requests/cost 只在真实给出时附加，缺失时省略（Rust 端按 None 读取），不估算补齐。
function usage(input, output, cacheRead, cacheWrite, mcp, limit, used, extra = {}) {
  const metrics = { mcp }
  if (count(input)) metrics.input = input
  if (count(output)) metrics.output = output
  if (count(cacheRead)) metrics.cache_read = cacheRead
  if (count(cacheWrite)) metrics.cache_write = cacheWrite
  if (count(limit) && limit && count(used) && used) {
    metrics.context_limit = limit
    metrics.context_used = used
  }
  if (count(extra.requests)) metrics.requests = extra.requests
  if (typeof extra.cost === 'number' && Number.isFinite(extra.cost) && extra.cost >= 0) metrics.cost = extra.cost
  send('metrics', JSON.stringify(metrics))
  if (count(input) && count(output)) send('usage', `${input} 输入 / ${output} 输出`)
}
function claudeUsage(result, mcp, last) {
  // modelUsage 已按本次 query 累计所有调用；流式 usage 仅用于末次主模型上下文，不能逐帧相加。
  const models = Object.values(result.modelUsage ?? {})
  const total = (key, fallback) => models.length ? sum(models.map(m => m[key])) : result.usage?.[fallback]
  const read = total('cacheReadInputTokens', 'cache_read_input_tokens')
  const write = total('cacheCreationInputTokens', 'cache_creation_input_tokens')
  const input = sum([total('inputTokens', 'input_tokens'), read ?? 0, write ?? 0])
  const used = last && sum([last.input_tokens, last.cache_read_input_tokens ?? 0, last.cache_creation_input_tokens ?? 0, last.output_tokens])
  const context = result.modelUsage?.[last?.model] ?? models.find(m => m.canonicalModel === last?.model) ?? (models.length === 1 ? models[0] : undefined)
  const requests = count(result.num_turns) ? result.num_turns : undefined
  const cost = typeof result.total_cost_usd === 'number' && Number.isFinite(result.total_cost_usd) && result.total_cost_usd >= 0 ? result.total_cost_usd : undefined
  usage(input, total('outputTokens', 'output_tokens'), read, write, mcp, context?.contextWindow, used, { requests, cost })
}
// 只接受本机 CLI 支持的强度；留空时不覆盖各模型的默认设置。
const efforts = {
  pi: ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'],
  claude: ['low', 'medium', 'high', 'xhigh', 'max'],
  codex: ['minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra', 'persistent'],
}
const seen = new Set()
function first(id, status) {
  if (!id || !status) return false
  const key = `${status}:${id}`
  if (seen.has(key)) return false
  seen.add(key)
  return true
}
// 耗时只接受真实给出的毫秒数：不足 1 秒显示毫秒，否则保留一位小数；缺失时不拼空段。
function elapsed(ms) {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms < 0) return ''
  return ms < 1000 ? `${Math.round(ms)}ms` : `${(ms / 1000).toFixed(1)}s`
}
function tool(id, name, status, durationMs) {
  // 同一次调用的进度会重复上报；不透传参数、路径、结果或 SDK 自由文本。
  if (typeof name === 'string' && /^[\w.-]{1,128}$/.test(name) && first(id, status)) {
    const took = elapsed(durationMs)
    send('tool', `${name} · ${status}${took ? ` · ${took}` : ''}`)
  }
}
async function config(path, reviver) {
  try {
    const text = await readFile(path, { encoding: 'utf8', signal: controller.signal })
    return JSON.parse(text.replace(/^\uFEFF/, ''), reviver)
  } catch (e) { if (e.code !== 'ENOENT') throw e; return {} }
}
const canonical = path => { try { return realpathSync(path) } catch { return path } }
const realHome = canonical(process.env.HOME || homedir())
const piAgentEnv = process.env.PI_CODING_AGENT_DIR?.trim()
const piAgentPath = piAgentEnv ? (isAbsolute(piAgentEnv) ? piAgentEnv : join(realHome, piAgentEnv)) : join(realHome, '.pi', 'agent')
const realPiDir = canonical(piAgentPath)
const realClaudeDir = process.env.CLAUDE_CONFIG_DIR || join(realHome, '.claude')
const realCodexHome = process.env.CODEX_HOME || join(realHome, '.codex')
const bridgeDir = dirname(fileURLToPath(import.meta.url))
const piApproval = join(bridgeDir, 'pi-approval.mjs')
const claudeHook = join(bridgeDir, 'claude-hook.mjs')

// 不继承登录令牌、命令型配置、项目环境或其他提供方的 Key。
function baseEnv(sandbox) {
  if (!sandbox || !isAbsolute(sandbox)) throw new BridgeError('缺少 SDK 隔离目录')
  return { HOME: sandbox, PATH: process.env.PATH || '/usr/bin:/bin', TMPDIR: sandbox, LANG: process.env.LANG || 'en_US.UTF-8' }
}
function shellQuote(text) {
  return `'${String(text).replaceAll("'", "'\\''")}'`
}
async function imageBlocks(paths) {
  return Promise.all(paths.map(async path => {
    const bytes = await readFile(path, { signal: controller.signal })
    const mimeType = bytes.subarray(0, 8).toString('hex') === '89504e470d0a1a0a' ? 'image/png'
      : bytes.subarray(0, 3).toString('hex') === 'ffd8ff' ? 'image/jpeg' : null
    if (!mimeType) throw new BridgeError('图片格式不正确，仅支持 PNG 或 JPEG')
    return { type: 'image', mimeType, data: bytes.toString('base64') }
  }))
}
function lineReader(stream, onLine) {
  stream.setEncoding('utf8')
  let buffer = ''
  stream.on('data', chunk => {
    buffer += chunk
    let index
    while ((index = buffer.indexOf('\n')) >= 0) {
      let line = buffer.slice(0, index)
      buffer = buffer.slice(index + 1)
      if (line.endsWith('\r')) line = line.slice(0, -1)
      if (line.trim()) onLine(line)
    }
  })
  stream.on('end', () => {
    const line = buffer.endsWith('\r') ? buffer.slice(0, -1) : buffer
    buffer = ''
    if (line.trim()) onLine(line)
  })
}
function collectStderr(stream) {
  const state = { text: '' }
  if (!stream) return state
  stream.setEncoding('utf8')
  stream.on('data', chunk => { if (state.text.length < 8192) state.text += chunk.slice(0, 8192 - state.text.length) })
  return state
}
function watchAbort(child) {
  const kill = () => { try { child.kill('SIGKILL') } catch {} }
  if (controller.signal.aborted) kill()
  else controller.signal.addEventListener('abort', kill, { once: true })
  return () => controller.signal.removeEventListener('abort', kill)
}
function findAgent(request, provider) {
  const label = { pi: 'Pi', claude: 'Claude', codex: 'Codex' }[provider]
  const given = request.agentPath
  if (typeof given === 'string' && given && isAbsolute(given)) {
    try {
      accessSync(given, constants.X_OK)
      return given
    } catch {
      throw new BridgeError(`未找到本机 ${label} 命令，请先安装并确保可执行`)
    }
  }
  for (const dir of (process.env.PATH || '').split(':')) {
    if (!dir) continue
    const candidate = resolve(dir, provider)
    try {
      accessSync(candidate, constants.X_OK)
      return candidate
    } catch {}
  }
  throw new BridgeError(`未找到本机 ${label} 命令，请先安装并确保可执行`)
}
async function closeChild(child) {
  try { child.stdin.end() } catch {}
  if (child.exitCode !== null) return
  await Promise.race([
    new Promise(resolve => child.once('exit', resolve)),
    new Promise(resolve => setTimeout(resolve, 250)),
  ])
  if (child.exitCode === null) {
    try { child.kill('SIGKILL') } catch {}
  }
}
async function listModels(provider, request) {
  // Claude 即使不发提示也会初始化用户配置；Codex 没有发现接口。
  if (provider !== 'pi') throw new BridgeError('此 SDK 不提供只读模型列表，请手动输入或使用默认模型')
  await validatePiConfig(realPiDir)
  const pi = findAgent(request, 'pi')
  controller.signal.throwIfAborted()
  if (!request.sandbox || !isAbsolute(request.sandbox)) throw new BridgeError('缺少 SDK 隔离目录')
  const agentDir = await createPiAgentDir(request.sandbox)
  const args = ['--mode', 'rpc', '--agent-dir', agentDir, '--no-session', '--offline', '--no-extensions', '--no-tools', '--no-mcp',
    '--no-skills', '--no-prompt-templates', '--no-context-files', '--no-themes', '--no-approve']
  const env = { ...process.env, PI_CODING_AGENT_DIR: agentDir, PI_OFFLINE: '1' }
  delete env.ANTHROPIC_OAUTH_TOKEN
  delete env.CLAUDE_CODE_OAUTH_TOKEN
  const child = spawn(pi, args, { cwd: process.cwd(), env, stdio: ['pipe', 'pipe', 'pipe'] })
  const removeAbort = watchAbort(child)
  let settled = false
  let resolveResponse, rejectResponse
  const response = new Promise((resolve, reject) => { resolveResponse = resolve; rejectResponse = reject })
  const fail = () => {
    if (settled) return
    settled = true
    rejectResponse(new BridgeError('无法读取本机 Pi 模型列表，请手动输入'))
  }
  child.once('error', fail)
  child.once('exit', fail)
  lineReader(child.stdout, line => {
    let rec
    try { rec = JSON.parse(line) } catch { return }
    if (rec.type !== 'response' || rec.id !== 'models' || settled) return
    settled = true
    if (rec.success && Array.isArray(rec.data?.models)) resolveResponse(rec.data.models)
    else rejectResponse(new BridgeError('无法读取本机 Pi 模型列表，请手动输入'))
  })
  try {
    child.stdin.write(JSON.stringify({ id: 'models', type: 'get_available_models' }) + '\n')
    const models = await response
    return new Set(models.map(m => `${m.provider}/${m.id}`.trim()).filter(Boolean))
  } finally {
    settled = true
    removeAbort()
    try { child.stdin.end() } catch {}
    try { child.kill('SIGKILL') } catch {}
  }
}
async function validatePiConfig(dir) {
  const check = value => {
    if (typeof value === 'string' && value.startsWith('!')) throw new BridgeError('Pi 不支持命令型模型配置')
    if (value && typeof value === 'object') for (const nested of Object.values(value)) check(nested)
  }
  check(await config(join(dir, 'models.json')))
  check(await config(join(dir, 'auth.json')))
}
async function createPiAgentDir(root) {
  const dir = await mkdtemp(join(root, 'pi-agent-'))
  // Pi 读写隔离目录里的配置时会加锁、迁移或刷新令牌，复制可避免改写用户的真实配置。
  for (const name of ['auth.json', 'settings.json', 'models.json']) {
    try { await copyFile(join(realPiDir, name), join(dir, name)) } catch (e) { if (e.code !== 'ENOENT') throw e }
  }
  return dir
}

class PiRpc {
  constructor(child, onEvent, onUi, onExit, exitMessage) {
    this.child = child
    this.onEvent = onEvent
    this.onUi = onUi
    this.pending = new Map()
    this.next = 0
    this.closed = false
    child.once('exit', () => {
      this.closed = true
      for (const pending of this.pending.values()) pending.reject(new BridgeError(exitMessage()))
      this.pending.clear()
      onExit(new BridgeError(exitMessage()))
    })
    child.once('error', () => onExit(new BridgeError('无法启动本机 Pi 命令')))
    lineReader(child.stdout, line => this.handleLine(line))
  }
  write(message) {
    if (this.closed || !this.child.stdin.writable) throw new BridgeError('Pi 进程不可用')
    this.child.stdin.write(JSON.stringify(message) + '\n')
  }
  request(type, params = {}) {
    const id = `r${++this.next}`
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject, type })
      try { this.write({ id, type, ...params }) } catch (e) { this.pending.delete(id); reject(e) }
    })
  }
  handleLine(line) {
    let rec
    try { rec = JSON.parse(line) } catch { return }
    if (rec.type === 'response' && rec.id && this.pending.has(rec.id)) {
      const pending = this.pending.get(rec.id)
      this.pending.delete(rec.id)
      if (rec.success) pending.resolve(rec)
      else pending.reject(new BridgeError(pending.type === 'prompt' ? 'Pi 请求失败，请检查模型配置和额度'
        : 'Pi 会话操作失败，请检查模型配置'))
      return
    }
    if (rec.type === 'extension_ui_request') {
      if (rec.method === 'confirm') {
        ask(String(rec.message ?? rec.title ?? '工具授权')).then(allow => {
          try { this.write({ type: 'extension_ui_response', id: rec.id, confirmed: allow === true }) } catch {}
        }).catch(() => {
          try { this.write({ type: 'extension_ui_response', id: rec.id, confirmed: false }) } catch {}
        })
      } else if (rec.method === 'notify') {
        const message = String(rec.message || '')
        if (message.startsWith('DOGGY_DIFF:')) send('diff', message.slice('DOGGY_DIFF:'.length))
        if (message.startsWith('DOGGY_TOOL:')) {
          const { id, name } = JSON.parse(message.slice('DOGGY_TOOL:'.length))
          tool(id, name, '执行中')
        }
      } else {
        try { this.write({ type: 'extension_ui_response', id: rec.id, cancelled: true }) } catch {}
      }
      return
    }
    this.onEvent(rec)
  }
}
const piMissingSession = text => /No session found matching|session.*not found/i.test(text)
async function piSessionDir() {
  // 与 src/ai/dashboard/logs.rs 的 Pi 日志目录规则保持一致。
  const env = process.env.PI_CODING_AGENT_SESSION_DIR?.trim()
  if (env) return isAbsolute(env) ? env : join(realHome, env)
  const { sessionDir } = await config(join(realPiDir, 'settings.json')).catch(() => ({}))
  if (typeof sessionDir === 'string' && sessionDir.trim()) {
    const value = sessionDir.trim()
    return isAbsolute(value) ? value : join(realPiDir, value)
  }
  return join(realPiDir, 'sessions')
}
async function findPiSession(dir, id) {
  const exact = `${id}.jsonl`, suffix = `_${id}.jsonl`
  async function scan(path, depth) {
    if (depth > 4) return
    let entries
    try { entries = await readdir(path, { withFileTypes: true }) } catch { return }
    for (const entry of entries) {
      if (entry.isFile() && (entry.name === exact || entry.name.endsWith(suffix))) return join(path, entry.name)
      if (entry.isDirectory()) {
        const found = await scan(join(path, entry.name), depth + 1)
        if (found) return found
      }
    }
  }
  return scan(dir, 0)
}
// 服务端错误原文可能包含请求数据，只向界面返回可核实的类别和状态码。
function piFailure(message = '') {
  const status = String(message).match(/^([45]\d\d)\b/)?.[1]
  if (status === '429') return '模型服务限流或额度不足（HTTP 429）'
  if (status === '401' || status === '403') return `模型服务拒绝访问（HTTP ${status}），请检查鉴权和模型权限`
  if (status) return `模型服务返回 HTTP ${status}`
  if (/timed?\s*out|UND_ERR_\w+_TIMEOUT/i.test(message)) return '模型服务响应超时'
  if (/UND_ERR_SOCKET|ECONNRESET|fetch failed/i.test(message)) return '模型服务连接中断'
  return 'Pi 请求失败，请检查模型配置和网络'
}
// 压缩摘要只来自 Pi 的运行输出，按 UTF-8 16 KiB 截断，仅用于当前轮的内存展示。
const COMPACTION_SUMMARY_MAX = 16 * 1024
function compactionSummary(text) {
  if (typeof text !== 'string') return ''
  const trimmed = text.trim()
  if (!trimmed) return ''
  const bytes = Buffer.from(trimmed, 'utf8')
  if (bytes.length <= COMPACTION_SUMMARY_MAX) return trimmed
  let end = COMPACTION_SUMMARY_MAX
  while (end > 0 && (bytes[end] & 0xc0) === 0x80) end--
  return bytes.subarray(0, end).toString('utf8')
}
async function pi(prompt, model, effort, request) {
  const { images, tools, sandbox, resume } = request
  const agent = findAgent(request, 'pi')
  await validatePiConfig(realPiDir)
  controller.signal.throwIfAborted()
  const sessions = await piSessionDir()
  let sessionFile
  if (resume) {
    if (!/^[\w.-]{1,200}$/.test(resume)) throw new BridgeError('未找到原生 Pi 会话记录，请重新导入或确认原记录存在')
    sessionFile = await findPiSession(sessions, resume)
    if (!sessionFile) throw new BridgeError('未找到原生 Pi 会话记录，请重新导入或确认原记录存在')
  }
  const agentDir = await createPiAgentDir(sandbox)
  const servers = tools ? await approvedServers((await config(join(realPiDir, 'mcp.json'))).mcpServers, ask) : {}
  if (tools) {
    send('step', 'Pi 仅启用逐次审批的文件工具、用户技能读取及本机 stdio MCP，禁用命令和项目扩展')
    const configured = Object.fromEntries(Object.entries(servers).map(([name, server]) => [name, { ...server, exposure: 'direct' }]))
    await writeFile(join(agentDir, 'mcp.json'), JSON.stringify({ mcpServers: configured }))
  }
  const args = ['--mode', 'rpc', '--agent-dir', agentDir, '--offline', '--no-skills', '--no-prompt-templates',
    '--no-context-files', '--no-themes', '--no-approve']
  if (resume) args.push('--session', sessionFile, '--session-dir', sessions)
  else args.push('--no-session')
  if (model) args.push('--model', model)
  if (effort) args.push('--thinking', effort)
  if (tools) args.push('--skill', join(realPiDir, 'skills'), '--no-extensions', '--extension', 'builtin:mcp', '--extension', piApproval,
    '--tools', 'read,write,edit,grep,find,ls,mcp__*')
  else args.push('--no-tools', '--no-extensions', '--no-mcp')
  const env = { ...baseEnv(sandbox), PI_CODING_AGENT_DIR: agentDir, PI_OFFLINE: '1' }
  const child = spawn(agent, args, { cwd: process.cwd(), env, stdio: ['pipe', 'pipe', 'pipe'] })
  const removeAbort = watchAbort(child)
  const stderr = collectStderr(child.stderr)
  let settled = false, resolveDone, rejectDone
  child.stderr?.on('data', () => {
    if (settled || !resume) return
    if (piMissingSession(stderr.text)) {
      settled = true
      rejectDone(new BridgeError('未找到原生 Pi 会话记录，请重新导入或确认原记录存在'))
      try { child.kill('SIGKILL') } catch {}
    }
  })
  const done = new Promise((resolve, reject) => { resolveDone = resolve; rejectDone = reject })
  done.catch(() => {})
  let lastStopReason = '', lastMessage, assistantCount = 0
  const rpc = new PiRpc(child, event => {
    if (event.type === 'auto_retry_start') {
      answered = false
      send('retry', `${piFailure(event.errorMessage)}，自动重试 ${event.attempt}/${event.maxAttempts}`)
    }
    if (event.type === 'turn_start') send('step', '已开始本轮请求')
    if (event.type === 'compaction_start') send('step', '正在压缩上下文')
    if (event.type === 'compaction_end') {
      send('step', event.result ? '上下文压缩完成' : '上下文压缩未完成')
      // 只转发 result.summary，不泄露其他压缩元数据或失败信息。
      const summary = compactionSummary(event.result?.summary)
      if (summary) send('compaction_summary', summary)
    }
    // Pi 在审批之前就发送 start，此时工具还没有执行。
    if (tools && event.type === 'tool_execution_start') tool(event.toolCallId, event.toolName, '准备调用')
    if (event.type === 'tool_execution_update' || event.type === 'summarization_retry_scheduled') activity()
    if (event.type === 'message_update') {
      const part = event.assistantMessageEvent
      if (part?.type === 'thinking_delta' || part?.type === 'toolcall_delta') activity()
      if (part?.type === 'thinking_delta') thinkingExcerpt(part.delta)
      if (part?.type === 'thinking_start') send('thinking', '开始思考')
      if (part?.type === 'thinking_end') {
        send('thinking', '思考结束')
        clearExcerpt()
      }
      if (part?.type === 'text_delta') delta(part.delta)
    }
    if (event.type === 'message_end' && event.message?.role === 'assistant') {
      assistantCount++
      lastMessage = event.message
      lastStopReason = event.message.stopReason || ''
      if (!answered) {
        const content = event.message.content
        const text = typeof content === 'string' ? content
          : Array.isArray(content) ? content.filter(part => part?.type === 'text').map(part => part.text || '').join('') : ''
        if (text) delta(text)
      }
    }
    if (tools && event.type === 'tool_execution_end') {
      tool(event.toolCallId, event.toolName, event.durationMs === undefined ? '未执行' : event.isError ? '失败' : '已完成', event.durationMs)
    }
    if (event.type === 'agent_settled' && !settled) {
      settled = true
      resolveDone(event)
    }
  }, () => {}, error => {
    if (!settled) {
      settled = true
      rejectDone(error)
    }
  }, () => resume && piMissingSession(stderr.text)
    ? '未找到原生 Pi 会话记录，请重新导入或确认原记录存在'
    : 'Pi 进程提前退出，请检查本机 Pi 配置')
  try {
    const stateResponse = await rpc.request('get_state')
    const state = stateResponse.data || {}
    const stateId = typeof state.sessionId === 'string' ? state.sessionId : ''
    if (resume && stateId !== resume) throw new BridgeError('原生 Pi 会话记录不一致，无法继续')
    const sessionId = stateId || resume
    if (sessionId) send('session', sessionId)
    const activeModel = state.model
    if (activeModel?.provider && activeModel?.id) send('model', `${activeModel.provider}/${activeModel.id}`)
    const thinking = state.thinkingLevel || effort || 'off'
    send('step', `已建立 Pi 会话 · 思考强度 ${thinking}`)
    const blocks = await imageBlocks(images)
    if (activeModel && blocks.length && Array.isArray(activeModel.input) && !activeModel.input.includes('image')) {
      throw new BridgeError('当前 Pi 模型不支持图片输入')
    }
    const before = await rpc.request('get_session_stats').then(r => r.data || {}, () => null)
    controller.signal.throwIfAborted()
    const response = await rpc.request('prompt', {
      message: prompt,
      ...(blocks.length ? { images: blocks.map(({ mimeType, data }) => ({ type: 'image', data, mimeType })) } : {}),
    })
    // Pi 在命令被本地处理时不会启动模型，也不会再发送 agent_settled。
    if (response.data?.disposition === 'handled') throw new BridgeError('Pi 已在本地处理该输入，未发起模型请求')
    const settledEvent = await done
    if (controller.signal.aborted || settledEvent.aborted || lastStopReason === 'aborted') throw new BridgeError('Pi 请求已取消')
    if (lastStopReason === 'error') throw new BridgeError(piFailure(lastMessage.errorMessage))
    const after = await rpc.request('get_session_stats').then(r => r.data || {}, () => null)
    const diff = (key, baseKey = key) => {
      const a = after?.tokens?.[key]
      const b = before?.tokens?.[baseKey]
      if (count(a)) return count(b) ? Math.max(0, a - b) : a
      return undefined
    }
    const input = diff('input')
    const output = diff('output')
    const cacheRead = diff('cacheRead')
    const cacheWrite = diff('cacheWrite')
    const totalInput = sum([input, cacheRead ?? 0, cacheWrite ?? 0])
    const beforeMessages = before?.assistantMessages
    const afterMessages = after?.assistantMessages
    const requests = count(afterMessages) ? (count(beforeMessages) ? Math.max(0, afterMessages - beforeMessages) : afterMessages)
      : assistantCount || undefined
    const contextUsage = after?.contextUsage
    const lastTotal = lastMessage?.usage?.totalTokens
    const used = count(lastTotal) && lastTotal === contextUsage?.tokens ? contextUsage?.tokens : undefined
    const rates = activeModel?.cost
    const priced = [rates, ...(rates?.tiers ?? [])].some(row => row && ['input', 'output', 'cacheRead', 'cacheWrite', 'imageOutput']
      .some(key => typeof row[key] === 'number' && row[key] > 0))
    const beforeCost = before?.cost, afterCost = after?.cost
    const costValue = typeof afterCost === 'number' && Number.isFinite(afterCost) && afterCost >= 0
      ? (typeof beforeCost === 'number' && Number.isFinite(beforeCost) && beforeCost >= 0 ? Math.max(0, afterCost - beforeCost) : afterCost)
      : undefined
    const cost = costValue !== undefined && (priced || costValue > 0) ? costValue : undefined
    usage(totalInput, output, cacheRead, cacheWrite, Object.keys(servers).length,
      contextUsage?.contextWindow, used, { requests, cost })
  } finally {
    removeAbort()
    await closeChild(child)
  }
}

async function claude(prompt, model, effort, request) {
  const { images, tools, sandbox, resume } = request
  const agent = findAgent(request, 'claude')
  const settings = await config(join(realClaudeDir, 'settings.json'))
  const local = settings.env
  const auth = local?.ANTHROPIC_AUTH_TOKEN || local?.ANTHROPIC_API_KEY || local?.ANTHROPIC_BASE_URL ? local : process.env
  const env = { ...baseEnv(sandbox), CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1',
    CLAUDE_CONFIG_DIR: resume ? realClaudeDir : sandbox }
  for (const name of ['ANTHROPIC_BASE_URL', 'ANTHROPIC_MODEL', 'ANTHROPIC_DEFAULT_OPUS_MODEL', 'ANTHROPIC_DEFAULT_SONNET_MODEL', 'ANTHROPIC_DEFAULT_HAIKU_MODEL']) {
    if (auth[name]) env[name] = auth[name]
  }
  if (auth.ANTHROPIC_AUTH_TOKEN?.trim()) env.ANTHROPIC_AUTH_TOKEN = auth.ANTHROPIC_AUTH_TOKEN
  else if (auth.ANTHROPIC_API_KEY?.trim()) env.ANTHROPIC_API_KEY = auth.ANTHROPIC_API_KEY
  else throw new BridgeError('Claude 未配置 API Key 或服务令牌，请检查 CC Switch 或自有 Key')
  const selectedModel = model || env.ANTHROPIC_MODEL || settings.model
  let servers = {}
  let hookServer = null
  let mcpPath = null
  if (tools) {
    send('step', 'Claude 仅启用逐次审批的文件工具及本机 stdio MCP，禁用技能、命令和项目扩展')
    servers = await approvedServers((await config(join(realHome, '.claude.json'))).mcpServers, ask)
    for (const server of Object.values(servers)) {
      server.env = { ...server.env, ANTHROPIC_API_KEY: '', ANTHROPIC_AUTH_TOKEN: '' }
    }
    const token = randomBytes(24).toString('hex')
    const server = createServer((req, res) => {
      let body = ''
      let large = false
      req.setEncoding('utf8')
      req.on('data', chunk => {
        if (large) return
        if (body.length + chunk.length > 1024 * 1024) { large = true; res.writeHead(413); res.end('{}'); return }
        body += chunk
      })
      req.on('end', async () => {
        if (large) return
        if (req.method !== 'POST' || req.url !== '/hook' || req.headers['x-doggy-token'] !== token) {
          res.writeHead(403); res.end('{}'); return
        }
        let event
        try { event = JSON.parse(body).event } catch { res.writeHead(400); res.end('{}'); return }
        let output = {}
        try {
          const name = event?.hook_event_name
          const id = event?.tool_use_id
          const toolName = event?.tool_name
          if (name === 'PreToolUse') {
            const known = ['Read', 'Write', 'Edit', 'Grep', 'Glob'].includes(toolName)
              || (typeof toolName === 'string' && toolName.startsWith('mcp__'))
            const allow = known && await approveTool(toolName, event?.tool_input, ask, servers, [], id)
            if (allow) tool(id, toolName, '执行中')
            output = { hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: allow ? 'allow' : 'deny' } }
          } else if (name === 'PostToolUse' || name === 'PostToolUseFailure') {
            const success = name === 'PostToolUse'
            await finishChange(id, success, send)
            tool(id, toolName, success ? '已完成' : '失败')
            output = {}
          }
        } catch {
          output = event?.hook_event_name === 'PreToolUse'
            ? { hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'deny' } } : {}
        }
        res.writeHead(200, { 'content-type': 'application/json' })
        res.end(JSON.stringify(output))
      })
    })
    await new Promise((resolve, reject) => {
      server.once('error', reject)
      server.listen(0, '127.0.0.1', resolve)
    })
    hookServer = server
    env.DOGGY_HOOK_URL = `http://127.0.0.1:${server.address().port}/hook`
    env.DOGGY_HOOK_TOKEN = token
    if (Object.keys(servers).length) {
      mcpPath = join(sandbox, `claude-mcp-${randomBytes(6).toString('hex')}.json`)
      await writeFile(mcpPath, JSON.stringify({ mcpServers: servers }), { mode: 0o600 })
    }
  }
  controller.signal.throwIfAborted()
  const args = ['--print', '--output-format', 'stream-json', '--verbose', '--input-format', 'stream-json',
    '--include-partial-messages', '--restricted', '--strict-mcp-config', '--disable-slash-commands',
    '--permission-mode', 'dontAsk']
  if (!resume) args.push('--no-session-persistence')
  else args.push('--resume', resume)
  if (selectedModel) args.push('--model', String(selectedModel))
  if (effort) args.push('--effort', effort)
  if (tools) {
    args.push('--tools', 'Read,Write,Edit,Grep,Glob')
    if (mcpPath) args.push('--mcp-config', mcpPath)
    const command = `${shellQuote(process.execPath)} ${shellQuote(claudeHook)}`
    const hook = [{ matcher: '*', hooks: [{ type: 'command', command }] }]
    const settingsJson = JSON.stringify({ hooks: { PreToolUse: hook, PostToolUse: hook, PostToolUseFailure: hook } })
    args.push('--settings', settingsJson)
  } else {
    args.push('--tools', '')
  }
  const content = [{ type: 'text', text: prompt }]
  for (const block of await imageBlocks(images)) {
    content.push({ type: 'image', source: { type: 'base64', media_type: block.mimeType, data: block.data } })
  }
  const child = spawn(agent, args, { cwd: process.cwd(), env, stdio: ['pipe', 'pipe', 'pipe'] })
  const removeAbort = watchAbort(child)
  const stderr = collectStderr(child.stderr)
  let settled = false, resolveResult, rejectResult
  const resultPromise = new Promise((resolve, reject) => { resolveResult = resolve; rejectResult = reject })
  resultPromise.catch(() => {})
  const pendingControlTools = new Map()
  let thinkingIndex, lastUsage, sawStart = false
  const fail = error => {
    if (settled) return
    settled = true
    rejectResult(error)
  }
  child.once('error', () => fail(new BridgeError('无法启动本机 Claude 命令')))
  child.once('exit', () => {
    if (!settled) fail(new BridgeError(resume ? '未找到原生 Claude 会话记录，请重新导入或确认原记录存在' : 'Claude 进程提前退出，请检查本机 Claude 配置'))
  })
  lineReader(child.stdout, line => {
    let rec
    try { rec = JSON.parse(line) } catch { return }
    if (rec.type === 'system' && rec.subtype === 'init') {
      if (resume && rec.session_id && rec.session_id !== resume) {
        fail(new BridgeError('原生 Claude 会话记录不一致，无法继续'))
        return
      }
      if (rec.session_id) send('session', rec.session_id)
      if (rec.model) send('model', rec.model)
      send('step', '已建立 Claude 会话')
      return
    }
    if (rec.type === 'system' && rec.subtype === 'api_retry' && rec.error_status === 401 && rec.error === 'authentication_failed') {
      fail(new BridgeError('Claude 请求鉴权失败（401），请核对 API Key 和服务配置'))
      return
    }
    if (rec.type === 'control_request') {
      void (async () => {
        const req = rec.request || {}
        let allow = false
        let toolName = req.tool_name
        if (req.subtype === 'can_use_tool') {
          const known = ['Read', 'Write', 'Edit', 'Grep', 'Glob'].includes(toolName)
            || (typeof toolName === 'string' && toolName.startsWith('mcp__'))
          allow = known && await approveTool(toolName, req.input, ask, servers, [], req.tool_use_id)
          if (allow) {
            tool(req.tool_use_id, toolName, '执行中')
            if (req.tool_use_id) pendingControlTools.set(req.tool_use_id, toolName)
          }
        }
        const response = allow
          ? { behavior: 'allow', updatedInput: req.input || {} }
          : { behavior: 'deny', message: '未获本次操作授权' }
        try {
          child.stdin.write(JSON.stringify({ type: 'control_response', response: { subtype: 'success', request_id: rec.request_id, response } }) + '\n')
        } catch {}
      })().catch(() => {})
      return
    }
    if (rec.type === 'stream_event') {
      const block = rec.event || {}
      if (block.type === 'content_block_delta' && block.delta?.type !== 'text_delta') activity()
      if (!rec.parent_tool_use_id && block.type === 'message_start') {
        if (!sawStart) { sawStart = true; send('step', '已开始本轮请求') }
        lastUsage = { ...block.message?.usage, model: block.message?.model }
      }
      if (!rec.parent_tool_use_id && block.type === 'message_delta' && lastUsage) {
        lastUsage = { ...lastUsage, ...block.usage }
      }
      if (block.type === 'content_block_start' && block.content_block?.type === 'thinking') {
        thinkingIndex = block.index
        send('thinking', '开始思考')
      }
      if (block.type === 'content_block_stop' && block.index === thinkingIndex) {
        thinkingIndex = undefined
        send('thinking', '思考结束')
      }
      if (block.delta?.type === 'text_delta' && block.index !== thinkingIndex) delta(block.delta.text)
      return
    }
    if (rec.type === 'user' && Array.isArray(rec.message?.content)) {
      for (const block of rec.message.content) {
        if (block?.type !== 'tool_result' || !block.tool_use_id) continue
        const failed = block.is_error === true
        if (pendingControlTools.has(block.tool_use_id)) {
          const name = pendingControlTools.get(block.tool_use_id)
          pendingControlTools.delete(block.tool_use_id)
          finishChange(block.tool_use_id, !failed, send).catch(() => {})
          tool(block.tool_use_id, name, failed ? '失败' : '已完成')
        }
      }
      return
    }
    if (rec.type === 'result') {
      if (!settled) {
        settled = true
        resolveResult(rec)
      }
    }
  })
  try {
    controller.signal.throwIfAborted()
    child.stdin.write(JSON.stringify({
      type: 'user', message: { role: 'user', content }, parent_tool_use_id: null, client_composed: true,
    }) + '\n')
    const result = await resultPromise
    controller.signal.throwIfAborted()
    if (result.is_error || result.subtype !== 'success') {
      await closeChild(child)
      const detail = `${stderr.text} ${JSON.stringify(result.errors || [])} ${typeof result.result === 'string' ? result.result : ''}`
      if (resume && /No conversation found|requires a valid session ID|session/i.test(detail)) {
        throw new BridgeError('未找到原生 Claude 会话记录，请重新导入或确认原记录存在')
      }
      if (result.api_error_status === 401) throw new BridgeError('Claude 请求鉴权失败（401），请核对 API Key 和服务配置')
      throw new BridgeError('Claude 请求失败，请检查 API Key 和模型')
    }
    if (!answered) delta(result.result)
    claudeUsage(result, Object.keys(servers).length, lastUsage)
  } finally {
    removeAbort()
    if (hookServer) await new Promise(resolve => hookServer.close(resolve))
    await closeChild(child)
  }
}

async function codex(prompt, model, effort, request) {
  const { images, sandbox, resume } = request
  const agent = findAgent(request, 'codex')
  const cfg = request.codex || {}
  const configured = cfg.baseUrl || cfg.key || cfg.envKey
  const envKey = process.env.CODEX_API_KEY || process.env.OPENAI_API_KEY
  const useEnv = !configured && (envKey || process.env.OPENAI_BASE_URL)
  let key, service
  if (useEnv) {
    key = envKey
    service = process.env.OPENAI_BASE_URL || 'https://api.openai.com/v1'
  } else {
    const fromFile = cfg.key || (cfg.envKey ? process.env[cfg.envKey] : (await config(join(realCodexHome, 'auth.json'))).OPENAI_API_KEY)
    key = fromFile
    service = cfg.baseUrl || 'https://api.openai.com/v1'
  }
  if (typeof key !== 'string' || !key.trim()) throw new BridgeError('Codex 未配置 API Key，请检查 CC Switch 或自有 Key')
  const endpoint = new URL(service)
  if (endpoint.username || endpoint.password || endpoint.search || endpoint.hash) {
    throw new BridgeError('Codex 服务地址不能包含凭据或查询参数')
  }
  if (images.length) await imageBlocks(images)
  controller.signal.throwIfAborted()
  let providerName = typeof cfg.provider === 'string' && /^[A-Za-z0-9_-]+$/.test(cfg.provider) ? cfg.provider : ''
  if (!providerName && resume) {
    const text = await readFile(join(realCodexHome, 'config.toml'), 'utf8').catch(() => '')
    providerName = text.match(/^\s*model_provider\s*=\s*["']([A-Za-z0-9_-]+)["']/m)?.[1] || 'openai'
  }
  providerName ||= 'doggy'
  const args = ['app-server', '-c', `model_provider=${providerName}`]
  if (providerName === 'openai') {
    args.push('-c', `openai_base_url=${JSON.stringify(service)}`)
  } else {
    args.push(
      '-c', `model_providers.${providerName}.name=${JSON.stringify(providerName === 'doggy' ? 'Doggy' : providerName)}`,
      '-c', `model_providers.${providerName}.base_url=${JSON.stringify(service)}`,
      '-c', `model_providers.${providerName}.wire_api=responses`,
      '-c', `model_providers.${providerName}.env_key=CODEX_API_KEY`,
      '-c', `model_providers.${providerName}.supports_websockets=false`,
    )
  }
  const env = { ...baseEnv(sandbox), CODEX_HOME: resume ? realCodexHome : sandbox }
  if (providerName === 'openai') env.OPENAI_API_KEY = key.trim()
  else env.CODEX_API_KEY = key.trim()
  const child = spawn(agent, args, { cwd: process.cwd(), env, stdio: ['pipe', 'pipe', 'pipe'] })
  const removeAbort = watchAbort(child)
  const stderr = collectStderr(child.stderr)
  let nextId = 0
  const pending = new Map()
  let closed = false
  let tokenUsage = null
  let streamed = new Map()
  let completionResolve, completionReject
  let completed = false
  const completion = new Promise((resolve, reject) => { completionResolve = resolve; completionReject = reject })
  completion.catch(() => {})
  const fail = error => {
    if (completed) return
    completed = true
    completionReject(error)
  }
  const write = message => {
    if (closed || !child.stdin.writable) throw new BridgeError('Codex 进程不可用')
    child.stdin.write(JSON.stringify(message) + '\n')
  }
  const respond = (id, result) => { try { write({ id, result }) } catch {} }
  const respondError = (id, message) => { try { write({ id, error: { code: -32000, message } }) } catch {} }
  const rpc = (method, params) => new Promise((resolve, reject) => {
    const id = ++nextId
    pending.set(id, { resolve, reject, method })
    try { write({ id, method, params }) } catch (e) { pending.delete(id); reject(e) }
  })
  child.once('error', () => fail(new BridgeError('无法启动本机 Codex 命令')))
  child.once('exit', () => {
    closed = true
    for (const item of pending.values()) item.reject(new BridgeError(resume ? '未找到原生 Codex 会话记录，请重新导入或确认原记录存在' : 'Codex 进程提前退出，请检查本机 Codex 配置'))
    pending.clear()
    if (!completed) {
      completed = true
      completionReject(new BridgeError(resume ? '未找到原生 Codex 会话记录，请重新导入或确认原记录存在' : 'Codex 进程提前退出，请检查本机 Codex 配置'))
    }
  })
  // Codex 只做对话，服务端权限请求一律拒绝。
  const handleServerRequest = msg => {
    const { id, method } = msg
    try {
      if (method === 'item/commandExecution/requestApproval' || method === 'execCommandApproval') {
        respond(id, { decision: method === 'execCommandApproval' ? 'denied' : 'decline' })
      } else if (method === 'item/fileChange/requestApproval' || method === 'applyPatchApproval') {
        respond(id, { decision: method === 'applyPatchApproval' ? 'denied' : 'decline' })
      } else if (method === 'item/permissions/requestApproval') {
        respond(id, { permissions: {}, scope: 'turn' })
      } else {
        respondError(id, '当前界面不支持此请求')
      }
    } catch {
      respondError(id, '审批失败')
    }
  }
  lineReader(child.stdout, line => {
    let msg
    try { msg = JSON.parse(line) } catch { return }
    if (msg.id != null && msg.method) {
      void handleServerRequest(msg)
      return
    }
    if (msg.id != null && pending.has(msg.id)) {
      const item = pending.get(msg.id)
      pending.delete(msg.id)
      if (msg.error) {
        const detail = String(msg.error.message || '')
        const missing = resume && /rollout|thread|not found|no rollout/i.test(detail)
        item.reject(new BridgeError(missing ? '未找到原生 Codex 会话记录，请重新导入或确认原记录存在'
          : /auth|api key|unauthorized/i.test(detail) ? 'Codex 未配置 API Key，请检查 CC Switch 或自有 Key'
            : 'Codex 请求失败，请检查 API Key、模型和额度'))
      } else item.resolve(msg.result)
      return
    }
    if (!msg.method) return
    const { method, params } = msg
    if (method === 'turn/started') {
      send('step', '已开始本轮请求')
      return
    }
    if (method === 'item/agentMessage/delta') {
      const id = params?.itemId || ''
      if (id) streamed.set(id, (streamed.get(id) || '') + (params?.delta || ''))
      delta(params?.delta)
      return
    }
    if (method === 'item/reasoning/summaryTextDelta' || method === 'item/reasoning/textDelta') {
      activity()
      return
    }
    if (method === 'item/started') {
      const item = params?.item
      if (item?.type === 'reasoning') send('thinking', '开始思考')
      if (item?.type === 'commandExecution' || item?.type === 'mcpToolCall' || item?.type === 'fileChange') {
        const name = item.type === 'mcpToolCall' ? (item.tool || 'mcp') : item.type === 'fileChange' ? 'fileChange' : 'commandExecution'
        tool(item.id, name, '执行中')
      }
      return
    }
    if (method === 'item/completed') {
      const item = params?.item
      if (item?.type === 'agentMessage') {
        const seen = streamed.get(item.id) || ''
        if (!seen) delta(item.text)
        else if (typeof item.text === 'string' && item.text.length > seen.length && item.text.startsWith(seen)) delta(item.text.slice(seen.length))
      } else if (item?.type === 'reasoning' && first(item.id, 'summary')) {
        // app-server 的公开摘要在 summary 数组中，不读取原始推理内容。
        const summary = Array.isArray(item.summary) ? item.summary.join('\n').trim() : ''
        if (summary) send('summary', summary)
        send('thinking', '思考结束')
      } else if (item?.type === 'commandExecution' || item?.type === 'mcpToolCall' || item?.type === 'fileChange') {
        const status = { completed: '已完成', failed: '失败', declined: '失败' }[item.status]
        const name = item.type === 'mcpToolCall' ? (item.tool || 'mcp') : item.type === 'fileChange' ? 'fileChange' : 'commandExecution'
        tool(item.id, name, status)
      }
      return
    }
    if (method === 'thread/tokenUsage/updated') {
      tokenUsage = params?.tokenUsage || null
      return
    }
    if (method === 'error') {
      if (params?.willRetry === true) return activity()
      fail(new BridgeError('Codex 请求失败，请检查 API Key、模型和额度'))
      return
    }
    if (method === 'turn/completed') {
      const turn = params?.turn
      if (turn?.status && turn.status !== 'completed') {
        fail(new BridgeError('Codex 请求失败，请检查 API Key、模型和额度'))
      } else if (!completed) {
        completed = true
        completionResolve(turn)
      }
    }
  })
  const modelValue = model || cfg.model
  const features = {
    shell_tool: false, unified_exec: false, view_image: false, browser_use: false,
    computer_use: false, in_app_browser: false, apps: false, multi_agent: false, multi_agent_v2: false,
    goals: false, hooks: false, plugins: false, skill_search: false, tool_suggest: false,
    send_async_message: false, skip_host_skill_discovery: true, shell_snapshot: false,
  }
  const threadConfig = {
    project_doc_max_bytes: 0, web_search: 'disabled', show_raw_agent_reasoning: false, mcp_servers: {}, features,
  }
  try {
    await rpc('initialize', { clientInfo: { name: 'doggy-toolbox', version: '0.1.0' } })
    try { write({ method: 'initialized' }) } catch {}
    let thread, threadResult
    const base = {
      cwd: process.cwd(),
      approvalPolicy: 'never',
      sandbox: 'read-only',
      config: threadConfig,
      ...(modelValue ? { model: modelValue } : {}),
    }
    if (resume) {
      threadResult = await rpc('thread/resume', { threadId: resume, ...base })
      thread = threadResult?.thread?.id
      if (!thread || thread !== resume) throw new BridgeError('原生 Codex 会话记录不一致，无法继续')
    } else {
      threadResult = await rpc('thread/start', { ...base, ephemeral: true })
      thread = threadResult?.thread?.id
      if (!thread) throw new BridgeError('Codex 会话启动失败，请检查本机 Codex 配置')
    }
    send('session', thread)
    if (typeof threadResult?.model === 'string') send('model', threadResult.model)
    send('step', '已建立 Codex 会话')
    const input = [{ type: 'text', text: prompt }]
    for (const [i, image] of images.entries()) {
      const alias = join(sandbox, `image-${i}.${/\.jpe?g$/i.test(image) ? 'jpg' : 'png'}`)
      await copyFile(image, alias)
      input.push({ type: 'localImage', path: alias })
    }
    await rpc('turn/start', { threadId: thread, input, ...(effort ? { effort } : {}) })
    await completion
    controller.signal.throwIfAborted()
    const tokens = tokenUsage?.last || tokenUsage?.total
    send('metrics', JSON.stringify({
      mcp: 0,
      ...(count(tokens?.inputTokens) ? { input: tokens.inputTokens } : {}),
      ...(count(tokens?.outputTokens) ? { output: tokens.outputTokens } : {}),
      ...(count(tokens?.cachedInputTokens) ? { cache_read: tokens.cachedInputTokens } : {}),
      ...(count(tokens?.cacheWriteInputTokens) ? { cache_write: tokens.cacheWriteInputTokens } : {}),
      requests: 1,
    }))
    if (count(tokens?.inputTokens) && count(tokens?.outputTokens)) send('usage', `${tokens.inputTokens} 输入 / ${tokens.outputTokens} 输出`)
  } finally {
    removeAbort()
    await closeChild(child)
  }
}

const input = lineReader(process.stdin, line => {
  if (started) {
    try {
      const message = JSON.parse(line)
      if (!message.cancel && typeof message.approve === 'boolean' && reply(message.approve)) return
    } catch {}
    controller.abort()
    return
  }
  started = true
  void runRequest(line)
})
process.stdin.on('end', () => {
  if (!started) process.exitCode = 1
  reply(false)
})
let started = false
async function runRequest(line) {
  let timeout, discovery = false
  try {
    const request = JSON.parse(line)
    const { provider, prompt, model, effort, action, images = [] } = request
    discovery = action === 'list_models'
    // 对话由桌面端按空闲时间兜底，只有模型发现使用固定时限。
    if (discovery) {
      timeout = setTimeout(() => controller.abort(new BridgeError('模型列表读取超时')), 12000)
      const models = await listModels(provider, request)
      controller.signal.throwIfAborted()
      for (const id of models) send('model', id)
      send('done')
      return
    }
    const run = new Map([['pi', pi], ['codex', codex], ['claude', claude]]).get(provider)
    if (!run || !prompt?.trim()) throw new BridgeError('无效请求')
    if (effort && !efforts[provider].includes(effort)) throw new BridgeError('无效请求：当前 SDK 不支持此思考强度')
    if (!Array.isArray(images) || images.some(p => typeof p !== 'string' || !isAbsolute(p))) throw new BridgeError('图片路径不正确')
    const resume = typeof request.resume === 'string' ? request.resume.trim() : ''
    const tools = request.tools === true && request.project === true
    if (request.tools === true && !tools) send('step', '未选择项目目录，本轮已禁用工具')
    await run(prompt, model?.trim() || undefined, effort || undefined, { ...request, images, tools, resume })
    controller.signal.throwIfAborted()
    if (!answered) throw new BridgeError('SDK 未返回正文，请检查 API Key 和模型配置')
    send('done')
  } catch (e) {
    const reason = e instanceof BridgeError ? e.message
      : discovery ? '无法读取本机 Agent 模型列表，请手动输入'
        : '本机 Agent 调用失败，请检查本机 CLI、配置、API Key 及网络'
    // 只有定时器带专属 reason，用户取消仍是默认 AbortError，避免把主动取消误报成超时。
    const abortedReason = controller.signal.reason instanceof BridgeError ? controller.signal.reason.message : '请求已取消'
    send('error', controller.signal.aborted ? abortedReason : reason)
    process.exitCode = 1
  } finally {
    clearTimeout(timeout)
    process.stdin.pause()
  }
}
