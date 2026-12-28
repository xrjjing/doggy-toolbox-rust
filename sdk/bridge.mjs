// 一次请求一个进程。标准输出仅写协议，提示和对话通过 stdin 传递。
import { copyFile, readFile } from 'node:fs/promises'
import { approvals, approvedServers, approveTool, finishChange } from './permissions.mjs'
import { homedir } from 'node:os'
import { isAbsolute, join } from 'node:path'
import { createInterface } from 'node:readline'
class BridgeError extends Error {}
const send = (type, text = '') => process.stdout.write(JSON.stringify({ type, text }) + '\n')
const controller = new AbortController()
const {ask, reply} = approvals(controller.signal, send)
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
// requests/cost 只在 SDK 真实给出时附加，缺失时省略（Rust 端按 None 读取），不估算补齐。
function usage(input, output, cacheRead, cacheWrite, mcp, limit, used, extra = {}) {
  const metrics = {mcp}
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
  // num_turns 是 SDK 返回的模型往返次数（工具循环每步一次）；费用是 SDK 对本次 query 全部调用的累计估算，不是账单。
  const requests = count(result.num_turns) ? result.num_turns : undefined
  const cost = typeof result.total_cost_usd === 'number' && Number.isFinite(result.total_cost_usd) && result.total_cost_usd >= 0 ? result.total_cost_usd : undefined
  usage(input, total('outputTokens', 'output_tokens'), read, write, mcp, context?.contextWindow, used, {requests, cost})
}
// 只接受 SDK 定义的强度；留空时不覆盖各模型的默认设置。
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
function tool(id, name, status) {
  // 同一次调用的进度会重复上报；不透传参数、路径、结果或 SDK 自由文本。
  if (typeof name === 'string' && /^[\w.-]{1,128}$/.test(name) && first(id, status)) send('tool', `${name} · ${status}`)
}
async function config(path, reviver) {
  try {
    const text = await readFile(path, {encoding: 'utf8', signal: controller.signal})
    return JSON.parse(text.replace(/^\uFEFF/, ''), reviver)
  } catch (e) { if (e.code !== 'ENOENT') throw e; return {} }
}
// 不继承登录令牌、命令型配置、项目环境或其他提供方的 Key。
function sdkEnv(sandbox) {
  if (!sandbox || !isAbsolute(sandbox)) throw new BridgeError('缺少 SDK 隔离目录')
  return {HOME: sandbox, PATH: process.env.PATH, TMPDIR: sandbox, LANG: process.env.LANG || 'en_US.UTF-8'}
}
async function imageBlocks(paths) {
  return Promise.all(paths.map(async path => {
    const bytes = await readFile(path, {signal: controller.signal})
    const mimeType = bytes.subarray(0, 8).toString('hex') === '89504e470d0a1a0a' ? 'image/png'
      : bytes.subarray(0, 3).toString('hex') === 'ffd8ff' ? 'image/jpeg' : null
    if (!mimeType) throw new BridgeError('图片格式不正确，仅支持 PNG 或 JPEG')
    return {type: 'image', mimeType, data: bytes.toString('base64')}
  }))
}
async function withPiModels(use) {
  process.env.PI_OFFLINE = '1' // 禁止 grep/find 缺依赖时自动下载可执行程序。
  // pi-ai 把 Anthropic 的 OAuth 环境变量也识别成 API Key。
  delete process.env.ANTHROPIC_OAUTH_TOKEN
  delete process.env.CLAUDE_CODE_OAUTH_TOKEN
  const sdk = await import('@earendil-works/pi-coding-agent')
  // Pi 1.11 的默认存储连读取都会建文件和锁；只读凭据类未从包根导出。
  const entry = import.meta.resolve('@earendil-works/pi-coding-agent')
  const { ReadOnlyAuthStorage } = await import(new URL('./core/auth-storage.js', entry))
  const dir = sdk.getAgentDir()
  // Pi 会执行以 ! 开头的 Key/请求头，且可能在选模型前刷新 OAuth；在 SDK 初始化前隔离。
  await config(join(dir, 'models.json'), (_, v) => {
    if (typeof v === 'string' && v.startsWith('!')) throw new BridgeError('Pi 不支持命令型模型配置')
    return v
  })
  class ApiKeys extends ReadOnlyAuthStorage {
    async read(id, opts) {
      const entry = await super.read(id, opts)
      if (entry?.type === 'api_key' && entry.key && !entry.key.startsWith('!')) return entry
    }
    async list(opts) { return (await super.list(opts)).filter(e => e.type === 'api_key') }
  }
  const credentials = new ApiKeys()
  const cache = await config(join(dir, 'models-store.json'))
  const readonly = async () => { throw Error('只读模型目录') }
  const modelsStore = {read: async id => Object.hasOwn(cache, id) ? cache[id] : undefined, write: readonly, delete: readonly}
  controller.signal.throwIfAborted()
  const runtime = await sdk.ModelRuntime.create({credentials, modelsStore, allowModelNetwork: false, signal: controller.signal})
  try {
    controller.signal.throwIfAborted()
    return await use({modelRuntime: runtime, sdk})
  } finally { await runtime.dispose() }
}
async function listModels(provider) {
  // Claude 即使不发提示也会初始化用户配置；Codex 没有发现接口。
  if (provider !== 'pi') throw new BridgeError('此 SDK 不提供只读模型列表，请手动输入或使用默认模型')
  return withPiModels(({modelRuntime}) => {
    const models = modelRuntime.getAvailableSnapshot()
    if (!models.length && modelRuntime.getError()) throw Error()
    return new Set(models.map(m => `${m.provider}/${m.id}`.trim()))
  })
}
async function codex(prompt, model, effort, {images, tools, sandbox, codex: cfg = {}}) {
  const { Codex } = await import('@openai/codex-sdk')
  const env = {...sdkEnv(sandbox), CODEX_HOME: sandbox}
  const home = process.env.CODEX_HOME || join(homedir(), '.codex')
  // 同一配置来源的地址与 Key 必须成对使用，禁止把环境中的另一家 Key 发给已选代理。
  const configured = cfg.baseUrl || cfg.key || cfg.envKey
  const envKey = process.env.CODEX_API_KEY || process.env.OPENAI_API_KEY
  const useEnv = !configured && (envKey || process.env.OPENAI_BASE_URL)
  const key = useEnv ? envKey : cfg.key || (cfg.envKey ? process.env[cfg.envKey] : (await config(join(home, 'auth.json'))).OPENAI_API_KEY)
  if (!key?.trim()) throw new BridgeError('Codex 未配置 API Key，请检查 CC Switch 或自有 Key')
  if (tools) send('step', 'Codex SDK 不提供逐次审批，本轮已禁用工具、MCP 和技能')
  controller.signal.throwIfAborted()
  // TS SDK 只提供 exec，不能拦截调用。自定义服务也通过环境变量鉴权，不把 Key 写进命令行。
  const service = (useEnv ? process.env.OPENAI_BASE_URL : cfg.baseUrl) || 'https://api.openai.com/v1'
  const endpoint = new URL(service)
  if (endpoint.username || endpoint.password || endpoint.search || endpoint.hash) throw new BridgeError('Codex 服务地址不能包含凭据或查询参数')
  process.chdir(sandbox)
  const client = new Codex({env: {...env, CODEX_API_KEY: key}, config: {
    model_provider: 'doggy', model_providers: {doggy: {name: 'Doggy', base_url: service, wire_api: 'responses', env_key: 'CODEX_API_KEY'}},
    features: {shell_tool: false, view_image: false, send_async_message: false, goals: false,
      hooks: false, plugins: false, multi_agent: false, multi_agent_v2: false, skip_host_skill_discovery: true, shell_snapshot: false},
    mcp_servers: {}, project_doc_max_bytes: 0, show_raw_agent_reasoning: false}})
  const thread = client.startThread({ model: model || cfg.model, workingDirectory: sandbox, modelReasoningEffort: effort, sandboxMode: 'read-only', skipGitRepoCheck: true,
    approvalPolicy: 'never', networkAccessEnabled: false, webSearchMode: 'disabled' })
  // Codex 原生图片标记会带文件名，只让它看到本轮目录下的相对别名。
  const content = [{type: 'text', text: prompt}]
  for (const [i, image] of images.entries()) {
    const path = `image-${i}.${/\.jpe?g$/i.test(image) ? 'jpg' : 'png'}`
    await copyFile(image, path)
    content.push({type: 'local_image', path})
  }
  const { events } = await thread.runStreamed(content, { signal: controller.signal })
  const turns = []
  for await (const e of events) {
    if (e.type === 'thread.started') {
      send('session', e.thread_id)
      send('step', '已建立 Codex 会话')
    }
    if (e.type === 'turn.started') send('step', '已开始本轮请求')
    if (e.type === 'item.completed' && e.item.type === 'agent_message') delta(e.item.text)
    // Codex 的 ReasoningItem 明确定义为摘要，只取完成帧，忽略中间更新。
    if (e.type === 'item.completed' && e.item.type === 'reasoning' && e.item.text.trim() && first(e.item.id, 'summary')) send('summary', e.item.text)
    if ((e.type === 'item.started' || e.type === 'item.completed') && e.item.type === 'mcp_tool_call') {
      tool(e.item.id, e.item.tool, {in_progress: '执行中', completed: '已完成', failed: '失败'}[e.item.status])
    }
    if (e.type === 'turn.completed') turns.push(e.usage)
    if (e.type === 'turn.failed') throw new BridgeError('Codex 请求失败，请检查 API Key、模型和额度')
  }
  // 与 SDK Thread.run 一样合并所有完成帧；Responses 的 input_tokens 已含缓存。
  const total = key => sum(turns.map(turn => turn[key]))
  // Codex 只在 turn.completed 给用量，没有独立请求数或费用字段；工具始终禁用时一个完成回合对应一次模型响应。
  // 若将来启用工具导致单回合内多次模型调用，这里按完成帧计数会低于实际请求数。
  usage(total('input_tokens'), total('output_tokens'), total('cached_input_tokens'), total('cache_write_input_tokens'), 0,
    undefined, undefined, {requests: turns.length || undefined})
}
async function claude(prompt, model, effort, {images, sandbox, tools}) {
  const { query } = await import('@anthropic-ai/claude-agent-sdk')
  const dir = process.env.CLAUDE_CONFIG_DIR || join(homedir(), '.claude')
  const settings = await config(join(dir, 'settings.json'))
  const env = {...sdkEnv(sandbox), CLAUDE_CONFIG_DIR: sandbox, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1'}
  // 只从一个来源读取整组连接信息；代理配置不完整时失败，不拼接另一来源的 Key。
  const local = settings.env
  const auth = local?.ANTHROPIC_AUTH_TOKEN || local?.ANTHROPIC_API_KEY || local?.ANTHROPIC_BASE_URL ? local : process.env
  for (const name of ['ANTHROPIC_BASE_URL', 'ANTHROPIC_MODEL', 'ANTHROPIC_DEFAULT_OPUS_MODEL', 'ANTHROPIC_DEFAULT_SONNET_MODEL', 'ANTHROPIC_DEFAULT_HAIKU_MODEL']) {
    if (auth[name]) env[name] = auth[name]
  }
  if (auth.ANTHROPIC_AUTH_TOKEN?.trim()) env.ANTHROPIC_AUTH_TOKEN = auth.ANTHROPIC_AUTH_TOKEN
  else if (auth.ANTHROPIC_API_KEY?.trim()) env.ANTHROPIC_API_KEY = auth.ANTHROPIC_API_KEY
  else throw new BridgeError('Claude 未配置 API Key 或服务令牌，请检查 CC Switch 或自有 Key')
  const content = [{type: 'text', text: prompt}]
  for (const {mimeType, data} of await imageBlocks(images)) {
    content.push({type: 'image', source: {type: 'base64', media_type: mimeType, data}})
  }
  async function* messages() {
    yield {type: 'user', message: {role: 'user', content}, parent_tool_use_id: null, client_composed: true}
  }
  controller.signal.throwIfAborted()
  const options = { tools: [], skills: [], permissionMode: 'dontAsk', persistSession: false, strictMcpConfig: true,
    env, cwd: sandbox, abortController: controller, model: model || env.ANTHROPIC_MODEL || settings.model, effort,
    settingSources: [], includePartialMessages: true, verbatimPrompts: true,
    canUseTool: async () => ({behavior:'deny', message:'没有逐次授权'}) }
  if (tools) {
    send('step', 'Claude 仅启用逐次审批的文件工具及本机 stdio MCP，禁用技能、命令和项目扩展')
    const servers = await approvedServers((await config(join(homedir(), '.claude.json'))).mcpServers, ask)
    for (const server of Object.values(servers)) {
      server.alwaysLoad = true
      server.env = {...server.env, ANTHROPIC_API_KEY: '', ANTHROPIC_AUTH_TOKEN: ''}
    }
    options.mcpServers = servers
    options.mcpServersDelivery = 'initialize'
    options.tools = ['Read', 'Write', 'Edit', 'Grep', 'Glob']
    options.systemPrompt = `你是开发工具助手。文件工具只允许使用工作目录 ${process.cwd()} 下的绝对路径。`
    const finish = {hooks:[async event => {
      const success = event.hook_event_name === 'PostToolUse'
      await finishChange(event.tool_use_id, success, send)
      // 短调用没有 tool_progress，结束钩子才是实际执行结果。
      tool(event.tool_use_id, event.tool_name, success ? '已完成' : '失败')
      return {}
    }]}
    // canUseTool 不覆盖自动放行的读取，必须在每个工具执行前给出显式决定。
    options.hooks = {
      PreToolUse: [{timeout: 190, hooks: [async event => {
        const known = options.tools.includes(event.tool_name) || event.tool_name.startsWith('mcp__')
        const allow = known && await approveTool(event.tool_name, event.tool_input, ask, servers, [], event.tool_use_id)
        return {hookSpecificOutput: {hookEventName: 'PreToolUse', permissionDecision: allow ? 'allow' : 'deny'}}
      }]}],
      PostToolUse: [finish], PostToolUseFailure: [finish],
    }
  }
  controller.signal.throwIfAborted()
  let thinkingIndex, lastUsage
  const session = query({prompt: messages(), options})
  try {
    for await (const e of session) {
      if (e.type === 'system' && e.subtype === 'init') {
        send('session', e.session_id)
        if (e.model) send('model', e.model)
        send('step', '已建立 Claude 会话')
      }
      // SDK 会把鉴权失败放在重试事件中，不能一直等到全局超时才提示。
      if (e.type === 'system' && e.subtype === 'api_retry' && e.error_status === 401 && e.error === 'authentication_failed') {
        throw new BridgeError('Claude 请求鉴权失败（401），请核对 API Key 和服务配置')
      }
      if (e.type === 'tool_progress') tool(e.tool_use_id, e.tool_name, '执行中')
      if (e.type === 'stream_event') {
        const block = e.event
        if (!e.parent_tool_use_id && block.type === 'message_start') lastUsage = {...block.message.usage, model:block.message.model}
        if (!e.parent_tool_use_id && block.type === 'message_delta' && lastUsage) lastUsage = {...lastUsage, ...block.usage}
        if (block.type === 'content_block_start' && block.content_block.type === 'thinking') {
          thinkingIndex = block.index
          send('thinking', '开始思考')
        }
        if (block.type === 'content_block_stop' && block.index === thinkingIndex) {
          thinkingIndex = undefined
          send('thinking', '思考结束')
        }
        if (block.delta?.type === 'text_delta' && block.index !== thinkingIndex) delta(block.delta.text)
      }
      if (e.type === 'result') {
        if (e.is_error || e.subtype !== 'success') throw new BridgeError('Claude 请求失败，请检查 API Key 和模型')
        if (!answered) delta(e.result)
        claudeUsage(e, Object.keys(options.mcpServers ?? {}).length, lastUsage)
      }
    }
  } finally { session.close() }
}
async function pi(prompt, name, effort, request) {
  return withPiModels(context => piSession(context, prompt, name, effort, request))
}
async function piSession({modelRuntime, sdk}, prompt, name, effort, {images, tools, sandbox}) {
  const { createAgentSession, DefaultResourceLoader, getAgentDir, SessionManager, SettingsManager } = sdk
  // 不加载项目代码或扩展包，只挂载桥接自己的审批与 SDK 内建 MCP。
  const cwd = process.cwd(), agentDir = getAgentDir()
  const { defaultProvider, defaultModel, defaultThinkingLevel } = await config(join(agentDir, 'settings.json'))
  const settingsManager = SettingsManager.inMemory({defaultProvider, defaultModel, defaultThinkingLevel}, {projectTrusted: false})
  const extensionFactories = []
  const skills = []
  let mcp = 0
  if (tools) {
    send('step', 'Pi 仅启用逐次审批的文件工具、用户技能读取及本机 stdio MCP，禁用命令和项目扩展')
    const servers = await approvedServers((await config(join(agentDir, 'mcp.json'))).mcpServers, ask)
    extensionFactories.push(pi => {
      pi.on('tool_call', async e => {
        if (!(await approveTool(e.toolName, e.input, ask, servers, skills, e.toolCallId))) return {block: true, reason: '未获本次操作授权'}
      })
      pi.on('tool_result', async e => {
        if (e.toolName === 'write' || e.toolName === 'edit') await finishChange(e.toolCallId, !e.isError, send)
      })
    })
    mcp = Object.keys(servers).length
    if (mcp) {
      const { StdioTransport } = await import('@earendil-works/pi-mcp')
      const entries = Object.entries(servers).map(([name, server]) => ({name, scope:'global', source:'mcp.json', config: {...server, exposure:'direct'}}))
      extensionFactories.push(sdk.createMcpExtension({
        loadConfig: () => ({servers: entries, autoEnableCodemode: false, errors: []}), logPath: join(sandbox, 'mcp.log'),
        createTransport: ({config}) => new StdioTransport({...config, cwd: sandbox, inheritEnv: false,
          env: {...sdkEnv(sandbox), ...config.env}, stderr: 'pipe'}),
      }))
    }
  }
  const loader = new DefaultResourceLoader({ cwd, agentDir, settingsManager: SettingsManager.inMemory(), appendSystemPrompt: [],
    noExtensions: true, extensionFactories, noSkills: true, additionalSkillPaths: tools ? [join(agentDir, 'skills')] : [], noPromptTemplates: true,
    noThemes: true, noContextFiles: true, systemPrompt: tools ? '你是开发工具助手。每次使用工具须经用户同意。' : '你是开发工具助手。仅以文字回答，不调用工具。' })
  await loader.reload()
  if (tools) {
    if (loader.getExtensions().errors.length) throw new BridgeError('Pi 审批组件初始化失败')
    skills.push(...loader.getSkills().skills.map(s => s.filePath))
  }
  controller.signal.throwIfAborted()
  const split = name?.indexOf('/') ?? -1
  const model = name && split > 0 ? modelRuntime.getModel(name.slice(0, split), name.slice(split + 1)) : undefined
  if (name && !model) throw new BridgeError('Pi 模型不存在，请用 provider/model 格式')
  const {session} = await createAgentSession({model, thinkingLevel: effort, modelRuntime, settingsManager,
    tools: tools ? ['read', 'write', 'edit', 'grep', 'find', 'ls', 'mcp__*'] : [], resourceLoader: loader,
    sessionManager: SessionManager.inMemory()})
  const abort = () => session.abort()
  try {
    if (!session.model || modelRuntime.isUsingOAuth(session.model.provider) || ['openai-codex', 'github-copilot'].includes(session.model.provider)
      || !(await modelRuntime.getAuth(session.model))?.auth.apiKey) {
      throw new BridgeError('Pi 未配置可用 API Key，请检查服务配置或自有 Key')
    }
    if (images.length && !session.model.input.includes('image')) throw new BridgeError('当前 Pi 模型不支持图片输入')
    controller.signal.throwIfAborted()
    controller.signal.addEventListener('abort', abort, {once:true})
    // 模型取自实际会话，不用请求值冒充 SDK 已选定的模型。
    if (session.model) send('model', `${session.model.provider}/${session.model.id}`)
    send('step', `已建立 Pi 会话 · 思考强度 ${session.thinkingLevel}`)
    session.subscribe(e => {
      if (e.type === 'auto_retry_start') {
        answered = false
        send('retry', `自动重试 ${e.attempt}/${e.maxAttempts}`)
      }
      if (e.type === 'turn_start') send('step', '已开始本轮请求')
      // Pi 也会为未执行的无效调用发送 start/end，只有实际执行才有 durationMs。
      if (e.type === 'tool_execution_end' && e.durationMs !== undefined) tool(e.toolCallId, e.toolName, e.isError ? '失败' : '已完成')
      if (e.type === 'message_update') {
        const part = e.assistantMessageEvent
        if (part.type === 'thinking_start') send('thinking', '开始思考')
        if (part.type === 'thinking_end') send('thinking', '思考结束')
        if (part.type === 'text_delta') delta(part.delta)
      }
    })
    if (tools) {
      if (!session.extensionRunner.hasHandlers('tool_call')) throw new BridgeError('Pi 审批组件不可用')
      await session.bindExtensions({})
    }
    await session.prompt(prompt, {images: await imageBlocks(images), expandPromptTemplates: false})
    const last = session.messages.at(-1)
    if (last?.stopReason === 'error') throw new BridgeError('Pi 请求失败，请检查模型配置和额度')
    // 本轮使用全新的内存会话；getSessionStats 覆盖每步助手、压缩等调用，末条只校验上下文不是估算值。
    const stats = session.getSessionStats()
    const {tokens, contextUsage} = stats
    const used = last?.usage?.totalTokens === contextUsage?.tokens ? contextUsage?.tokens : undefined
    const entries = session.sessionManager.getEntries()
    // 与 getSessionStats 的汇总范围一致：助手消息、独立 usage 条目、压缩/分支摘要和带用量的工具结果各算一次模型调用。
    const requests = entries.reduce((n, entry) => {
      if (entry.type === 'message') {
        return n + (entry.message.role === 'assistant' || (entry.message.role === 'toolResult' && entry.message.usage) ? 1 : 0)
      }
      if (entry.type === 'usage') return n + 1
      if ((entry.type === 'compaction' || entry.type === 'branch_summary') && entry.usage) return n + 1
      return n
    }, 0)
    // Pi 的 cost 是模型目录价格或服务商回传金额；目录未配置价格时全为 0，无法区分免费与缺价，按未提供处理。
    const rates = session.model?.cost
    const priced = [rates, ...(rates?.tiers ?? [])].some(row => row && ['input', 'output', 'cacheRead', 'cacheWrite', 'imageOutput']
      .some(key => typeof row[key] === 'number' && row[key] > 0))
    const reported = entries.some(entry => {
      const value = entry.type === 'message' ? entry.message.usage : entry.usage
      return value?.cost?.totalFromProvider === true
    })
    const cost = Number.isFinite(stats.cost) && stats.cost >= 0 && (priced || reported) ? stats.cost : undefined
    usage(tokens.input + tokens.cacheRead + tokens.cacheWrite, tokens.output, tokens.cacheRead, tokens.cacheWrite,
      mcp, contextUsage?.contextWindow, used, {requests, cost})
  } finally {
    controller.signal.removeEventListener('abort', abort)
    if (tools) await session.extensionRunner.emit({type:'session_shutdown', reason:'quit'})
    session.dispose()
  }
}
const input = createInterface({input: process.stdin})
let started = false
input.on('line', async line => {
  if (started) {
    try {
      const message = JSON.parse(line)
      if (!message.cancel && typeof message.approve === 'boolean' && reply(message.approve)) return
    } catch { /* 无效控制帧按取消处理。 */ }
    return controller.abort()
  }
  started = true
  let timeout, discovery = false
  try {
    const request = JSON.parse(line)
    const { provider, prompt, model, effort, action, images = [] } = request
    discovery = action === 'list_models'
    timeout = setTimeout(() => controller.abort(), discovery ? 12000 : 180000)
    if (discovery) {
      const models = await listModels(provider)
      controller.signal.throwIfAborted()
      for (const id of models) send('model', id)
      send('done')
      return
    }
    const run = new Map([['pi', pi], ['codex', codex], ['claude', claude]]).get(provider)
    if (!run || !prompt?.trim()) throw new BridgeError('无效请求')
    if (effort && !efforts[provider].includes(effort)) throw new BridgeError('无效请求：当前 SDK 不支持此思考强度')
    if (!Array.isArray(images) || images.some(p => typeof p !== 'string' || !isAbsolute(p))) throw new BridgeError('图片路径不正确')
    const tools = request.tools === true && request.project === true
    if (request.tools === true && !tools) send('step', '未选择项目目录，本轮已禁用工具')
    await run(prompt, model?.trim() || undefined, effort || undefined, {...request, images, tools})
    controller.signal.throwIfAborted()
    if (!answered) throw new BridgeError('SDK 未返回正文，请检查 API Key 和模型配置')
    send('done')
  } catch (e) {
    // SDK 异常可能包含原始报文，不能直接展示或落盘。
    const reason = e instanceof BridgeError ? e.message : discovery ? '无法读取 SDK 模型列表，请手动输入' : 'SDK 调用失败，请检查依赖、API Key 及网络'
    send('error', controller.signal.aborted ? '请求取消或超时' : reason)
    process.exitCode = 1
  } finally { clearTimeout(timeout); input.close(); process.stdin.pause() }
})
input.on('close', () => {
  if (!started) process.exitCode = 1
  reply(false)
})
