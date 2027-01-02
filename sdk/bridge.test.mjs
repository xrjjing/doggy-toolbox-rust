// 由 runtime.rs 的 isolated_sdk_bridge 在全新临时 HOME 内运行，只向回环服务发送合成数据。
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir, readdir, realpath, readFile, symlink, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'
import { approvals, approveTool, finishChange } from './permissions.mjs'

const root = process.cwd()
assert.equal(root, await realpath(process.env.HOME))
assert.equal(root, await realpath(process.env.TMPDIR))
const bridge = fileURLToPath(new URL('./bridge.mjs', import.meta.url))
const image = join(root, 'fixture.png')
await writeFile(image, Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=', 'base64'))
const requests = []
let mode, output, mcp = false, editing = false, skillFile = ''
// 回环服务只模拟模型，写入、再编辑与计量都经过真实 SDK。每步输入分别为 10、20、30（含读 2 写 1）。
function respond(res) {
  res.writeHead(200, {'content-type':'text/event-stream'})
  const step = requests.length, done = step > (editing ? 2 : 1), piMode = mode === 'pi' || mode === 'pi-skill'
  const content = 'approved-fixture'
  const name = mcp ? 'mcp__fixture__echo' : piMode ? (mode === 'pi-skill' ? 'read' : step === 1 ? 'write' : 'edit') : (step === 1 ? 'Write' : 'Edit')
  const input = mcp ? {word:'hi'} : mode === 'pi-skill' ? {path:skillFile} : piMode ? (step === 1 ? {path:output,content} :
    {path:output,edits:[{oldText:content,newText:'edited-fixture'}]}) : (step === 1 ? {file_path:output,content} :
    {file_path:output,old_string:content,new_string:'edited-fixture'})
  const send = (type, args) => res.write(`event: ${type}\ndata: ${JSON.stringify({type, ...args})}\n\n`)
  if (mode === 'codex') {
    const message = {type:'message',id:'msg_01',role:'assistant',content:[{type:'output_text',text:'OK'}]}
    send('response.created', {response:{id:'resp_01'}})
    send('response.output_item.done', {item:{type:'reasoning',id:'rs_01',summary:[{type:'summary_text',text:'公开摘要'}]},output_index:0})
    send('response.output_item.done', {item:message, output_index:1})
    send('response.completed', {response:{id:'resp_01',status:'completed',output:[message],
      usage:{input_tokens:10,input_tokens_details:{cached_tokens:2,cache_write_tokens:1},output_tokens:3,total_tokens:13}}})
    res.end()
  } else if (piMode) {
    const chunk = (delta, finish_reason = null, usage) => res.write(`data: ${JSON.stringify({id:`id${step}`, model:'vision', choices:[{index:0, delta, finish_reason}], usage})}\n\n`)
    chunk(done ? {role:'assistant',content:'OK'} : {role:'assistant', tool_calls:[{index:0,id:`test${step}`,type:'function',function:{name,arguments:JSON.stringify(input)}}]})
    chunk({}, done ? 'stop' : 'tool_calls', {prompt_tokens:10*step,completion_tokens:3,prompt_tokens_details:{cached_tokens:2,cache_write_tokens:1}})
    res.end('data: [DONE]\n\n')
  } else {
    send('message_start',{message:{id:`msg_${step}`,type:'message',role:'assistant',model:'claude-sonnet-4-6',content:[],stop_reason:null,
      usage:{input_tokens:10*step-3,cache_read_input_tokens:2,cache_creation_input_tokens:1,output_tokens:0}}})
    send('content_block_start',{index:0,content_block:done ? {type:'text',text:''} : {type:'tool_use',id:`toolu_0${step}`,name,input:{}}})
    send('content_block_delta',{index:0,delta:done ? {type:'text_delta',text:'OK'} : {type:'input_json_delta',partial_json:JSON.stringify(input)}})
    send('content_block_stop',{index:0})
    send('message_delta',{delta:{stop_reason:done ? 'end_turn' : 'tool_use',stop_sequence:null},usage:{output_tokens:3}})
    send('message_stop',{})
    res.end()
  }
}
const server = createServer(async (req, res) => {
  let body = ''
  for await (const chunk of req) body += chunk
  if (!body) {res.writeHead(404).end(); return}
  const payload = JSON.parse(body)
  requests.push({payload, key: req.headers.authorization || req.headers['x-api-key']})
  if (mode === 'pi-thinking' || mode === 'pi-thinking-long') {
    res.writeHead(200, {'content-type':'text/event-stream'})
    const chunk = delta => res.write(`data: ${JSON.stringify({choices:[{index:0, delta}]})}\n\n`)
    if (mode === 'pi-thinking') {
      chunk({reasoning_content:'先核对状态行'})
    } else {
      // 首段超过摘录上限，第二段隔 1 秒到达，用于核对按码点截断与 500ms 节流。
      chunk({reasoning_content:'核'.repeat(200)})
      await new Promise(resolve => setTimeout(resolve, 1000))
      chunk({reasoning_content:`${'对'.repeat(110)}🙂尾巴`})
    }
    chunk({content:'OK'})
    return res.end('data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')
  }
  if (mode) return respond(res)
  res.writeHead(401, {'content-type': 'application/json'})
  res.end(JSON.stringify({type: 'error', error: {type: 'authentication_error', message: 'private-fixture'}}))
})
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
const baseUrl = `http://127.0.0.1:${server.address().port}`
const pi = join(root, '.pi/agent')
await mkdir(pi, {recursive: true})
await writeFile(join(pi, 'models.json'), JSON.stringify({providers: {fixture: {
  api: 'openai-completions', baseUrl, apiKey: 'test-key', models: [
    {id:'vision', input:['text','image'],contextWindow:64000},
    // 独立价格用于核对 Pi 按目录价格得到的费用估算。
    {id:'priced', input:['text','image'],contextWindow:64000, cost:{input:1,output:2,cacheRead:0.5,cacheWrite:0.5}},
  ]
}}}))
await writeFile(join(pi, 'settings.json'), JSON.stringify({defaultProvider: 'fixture', defaultModel: 'vision'}))
let runId = 0
async function run(provider, tools = false, allow = false, incomplete = false, model = undefined, workdir = root, extraEnv = {}) {
  const sandbox = join(root, `run-${runId++}`)
  await mkdir(sandbox)
  const child = spawn(process.execPath, [bridge], {cwd: workdir, env: {...process.env,
    ANTHROPIC_BASE_URL: baseUrl, ANTHROPIC_AUTH_TOKEN: 'test-key', OPENAI_API_KEY: 'other-key', ...extraEnv}})
  const events = []
  const timeout = setTimeout(() => child.stdin.write('{"cancel":true}\n'), 15000)
  try {
    child.stdin.write(JSON.stringify({provider, tools, project:true, sandbox, prompt: '测试', images:[image], model,
      codex: {baseUrl, key:incomplete ? undefined : 'test-key', model:'gpt-5.4'}}) + '\n')
    for await (const line of createInterface({input:child.stdout})) {
      assert.doesNotMatch(line, /private-fixture|test-key/)
      const e = JSON.parse(line)
      if (e.type === 'approval') {
        if (skillFile) assert.equal(e.text, `读取文件：${skillFile}`)
        else if (!mcp) {
          assert.ok(!e.text.includes(root))
          assert.ok(e.text.includes(output.slice(root.length + 1)))
          assert.match(e.text, /预览（未执行）/)
          assert.match(e.text, /\+ (approved|edited)-fixture/)
        } else if (e.text.startsWith('启动')) assert.match(e.text, /MCP 服务 (fixture|declined)（仅本轮/)
        else assert.match(e.text, /MCP 服务 fixture 的工具 mcp__fixture__echo（仅本次）/)
        const approve = mcp && e.text.startsWith('启动') ? e.text.includes('服务 fixture（') : allow
        child.stdin.write(JSON.stringify({approve}) + '\n')
      }
      events.push(e)
    }
    return events
  } finally {clearTimeout(timeout); child.stdin.end()}
}
async function listModels(sandbox, extraEnv = {}) {
  const child = spawn(process.execPath, [bridge], {env: {...process.env, ...extraEnv}})
  const events = []
  const timeout = setTimeout(() => child.stdin.write('{"cancel":true}\n'), 15000)
  try {
    child.stdin.write(JSON.stringify({provider: 'pi', action: 'list_models', sandbox}) + '\n')
    for await (const line of createInterface({input:child.stdout})) {
      assert.doesNotMatch(line, /private-fixture|test-key/)
      events.push(JSON.parse(line))
    }
    return events
  } finally {clearTimeout(timeout); child.stdin.end()}
}
try {
  const abort = new AbortController(), queue = []
  const {ask, reply} = approvals(abort.signal, (_, text) => queue.push(text))
  const results = Promise.all([ask('first'), ask('second'), ask('third')])
  await new Promise(setImmediate)
  assert.deepEqual(queue, ['first'])
  assert.ok(reply(true))
  assert.ok(!reply(true))
  await new Promise(setImmediate)
  assert.deepEqual(queue, ['first','second'])
  abort.abort()
  assert.deepEqual(await results, [true,false,false])
  for (const name of ['read','Read','write','Write','edit','Edit']) {
    assert.equal(await approveTool(name, {path:image,file_path:image,content:'x'}, () => true, {}), false)
  }
  assert.equal(await approveTool('read', {path:'..'}, () => true, {}), false)
  const notices = [], diffs = []
  const allow = text => { notices.push(text); return true }
  const capture = (type, text) => { assert.equal(type, 'diff'); diffs.push(JSON.parse(text)) }
  const path = 'change.txt'
  await writeFile(path, 'top\nbefore\nbottom')
  await symlink(path, 'link.txt')
  for (const bad of ['link.txt', '../outside.txt']) assert.equal(await approveTool('write', {path:bad,content:'x'}, allow, {}), false)
  assert.equal(notices.length, 0)
  assert.ok(await approveTool('write', {path,content:'top\nproposal\nbottom'}, allow, {}, [], 'success'))
  assert.match(notices.at(-1), /- before\n\+ proposal/)
  await writeFile(path, 'top\nactual\nbottom')
  await finishChange('success', true, capture)
  assert.deepEqual(diffs, [{path,start:2,before:'before',after:'actual',truncated:false}])
  assert.ok(await approveTool('write', {path,content:'proposed'}, allow, {}, [], 'failed'))
  await finishChange('failed', false, capture)
  await finishChange('failed', true, capture)
  assert.equal(diffs.length, 1)
  assert.ok(await approveTool('edit', {path,edits:[{oldText:'top',newText:'first'},{oldText:'bottom',newText:'last'}]}, allow, {}))
  assert.match(notices.at(-1), /- top\n\+ first\n- bottom\n\+ last/)
  assert.ok(await approveTool('Edit', {file_path:join(root,path),old_string:'actual',new_string:'next',replace_all:true}, allow, {}))
  assert.match(notices.at(-1), /替换全部[\s\S]*- actual\n\+ next/)
  assert.equal(await approveTool('write', {path,content:'proposal'}, async () => {
    await writeFile(path, 'changed during approval')
    return true
  }, {}), false)
  const leak = 'private-fixture'
  assert.ok(await approveTool('write', {path,content:`Authorization: Bearer ${leak}`}, allow, {}))
  assert.ok(!notices.at(-1).includes(leak) && notices.at(-1).includes('无法展示差异'))
  for (const [file, text] of [['.env',leak], ['key.txt',`API_KEY=${leak}`], ['binary.txt','\x00'], ['large.txt','x'.repeat(1024*1024+1)]]) {
    await writeFile(file, text)
    assert.ok(await approveTool('write', {path:file,content:'safe'}, allow, {}, [], file))
    assert.match(notices.at(-1), /4 字节.*\n无法展示差异/)
    assert.ok(!notices.at(-1).includes(leak))
    await writeFile(file, 'safe')
    await finishChange(file, true, capture)
  }
  assert.equal(diffs.length, 1)
  assert.ok(await approveTool('write', {path,content:'a'.repeat(6000)}, allow, {}, [], 'long'))
  assert.match(notices.at(-1), /已截断/)
  await writeFile(path, 'b'.repeat(5000))
  await finishChange('long', true, capture)
  assert.ok(diffs.at(-1).truncated && diffs.at(-1).after === 'b'.repeat(1200))
  for (const provider of ['codex', 'pi', 'claude']) {
    requests.length = 0
    const events = await run(provider)
    console.log(provider, '核对隔离请求：图片、鉴权、禁工具和异常脱敏')
    const request = requests.find(r => JSON.stringify(r.payload).includes('iVBOR'))
    assert.ok(request, `${provider} 未收到图片`)
    assert.ok(!JSON.stringify(request.payload).includes(image))
    assert.equal(request.key, 'Bearer test-key')
    // Codex 始终保留向会话回消息的 message_user 命名空间；不得出现文件、执行或网络工具。
    for (const t of request.payload.tools || []) assert.ok(provider === 'codex' && t.name === 'message_user')
    assert.equal(events.at(-1).type, 'error')
    if (provider === 'pi') assert.match(events.at(-1).text, /401/)
  }
  mode = 'pi-thinking'
  const thinking = await run('pi')
  assert.equal(thinking.at(-1).type, 'done')
  assert.ok(thinking.some(e => e.type === 'activity' && !e.text), '思考中应只发送空的活动信号')
  assert.equal(thinking.filter(e => e.type === 'delta').map(e => e.text).join(''), 'OK')
  assert.deepEqual(thinking.filter(e => e.type === 'thinking_excerpt').map(e => e.text), ['先核对状态行'], '思考摘录只报文本本身')
  mode = 'pi-thinking-long'
  const excerpts = (await run('pi')).filter(e => e.type === 'thinking_excerpt').map(e => e.text)
  const thought = '核'.repeat(200) + '对'.repeat(110) + '🙂尾巴'
  assert.equal(excerpts.length, 2, `两段思考隔 1 秒到达，应各上报一次：${excerpts.join(' | ')}`)
  assert.equal(excerpts[0], '核'.repeat(120), '摘录只留最近 120 个码点')
  assert.ok(thought.endsWith(excerpts[1]) && excerpts[1].endsWith('🙂尾巴'), '摘录应随思考累积到最新文本')
  for (const text of excerpts) {
    assert.ok([...text].length <= 120, `摘录超过 120 字：${[...text].length}`)
    assert.ok(!text.includes('\n'), '摘录应折成一行')
    assert.ok([...text].every(c => c.length > 1 || c.charCodeAt(0) < 0xd800 || c.charCodeAt(0) > 0xdfff), `截断切开了码点：${text}`)
  }
  mode = 'codex'
  requests.length = 0
  const codexEvents = await run(mode, true)
  assert.equal(codexEvents.at(-1).type, 'done')
  assert.deepEqual(codexEvents.filter(e => e.type === 'summary').map(e => e.text), ['公开摘要'])
  assert.ok(!codexEvents.some(e => ['approval', 'tool'].includes(e.type)), 'Codex 传入 tools:true 仍出现工具或审批')
  const codexTools = (requests[0].payload.tools || []).map(t => t.name || t.function?.name)
  assert.ok(codexTools.every(name => name === 'message_user'), `Codex 传入 tools:true 仍放开工具：${codexTools.join(',')}`)
  const codexMetrics = JSON.parse(codexEvents.find(e => e.type === 'metrics').text)
  console.log(mode, codexMetrics)
  assert.deepEqual(codexMetrics, {input:10, output:3, cache_read:2, cache_write:1, mcp:0, requests:1})
  assert.equal(Object.hasOwn(codexMetrics, 'cost'), false, 'Codex 没有费用字段时不能补值')
  for (mode of ['pi','claude']) {
    requests.length = 0
    output = join(root, `disabled-${mode}.txt`)
    const events = await run(mode)
    assert.ok(!events.some(e => ['approval','tool'].includes(e.type)))
    await assert.rejects(readFile(output), {code:'ENOENT'})
  }
  // 配置价格后按两次模型响应用量独立核算：每步净输入 10*step-3、输出 3、缓存读 2、写 1。
  {
    mode = 'pi'
    mcp = false
    editing = false
    requests.length = 0
    output = join(root, 'pi-priced.txt')
    const events = await run('pi', true, false, false, 'fixture/priced')
    assert.equal(events.at(-1).type, 'done')
    const metrics = JSON.parse(events.find(e => e.type === 'metrics').text)
    assert.equal(metrics.requests, 2)
    const expected = [1, 2].reduce((total, step) =>
      total + ((10 * step - 3) * 1 + 3 * 2 + 2 * 0.5 + 1 * 0.5) / 1e6, 0)
    assert.ok(Math.abs(metrics.cost - expected) < 1e-12, `Pi 费用估算 ${metrics.cost} 与独立核算 ${expected} 不符`)
  }
  const script = join(root, 'server.mjs')
  await writeFile(script, `
    import { createInterface } from 'node:readline'
    import { writeFileSync } from 'node:fs'
    if (process.env.ANTHROPIC_AUTH_TOKEN || process.env.ANTHROPIC_API_KEY) process.exit(2)
    for await (const line of createInterface({input:process.stdin})) {
      const {id,method,params} = JSON.parse(line)
      if (id == null) continue
      let result = {}
      if (method === 'initialize') result = {protocolVersion:params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:'fixture',version:'1'}}
      if (method === 'tools/list') result = {tools:[{name:'echo',description:'echo',inputSchema:{type:'object',properties:{word:{type:'string'}}}}]}
      if (method === 'tools/call') {
        writeFileSync(process.argv[2],params.arguments.word)
        // 故意慢于 1 秒，用于核对工具耗时的秒时显示分支。
        await new Promise(resolve => setTimeout(resolve, 1200))
        result = {content:[{type:'text',text:'ok'}]}
      }
      console.log(JSON.stringify({jsonrpc:'2.0',id,result}))
    }
  `)
  for (mcp of [false,true]) for (mode of ['pi','claude']) {
    for (const allow of [false,true]) {
      requests.length = 0
      output = join(root, `${mode}-${allow}-${mcp}.txt`)
      editing = allow && !mcp
      if (mcp) await writeFile(mode === 'pi' ? join(pi, 'mcp.json') : join(root, '.claude.json'),
        JSON.stringify({mcpServers:{fixture:{command:process.execPath,args:[script,output]},
          declined:{command:process.execPath,args:[script]},disabled:{command:process.execPath,enabled:false}}}))
      const events = await run(mode, true, allow)
      console.log(mode, mcp ? 'MCP' : 'write', allow ? '允许' : '拒绝', events.map(e => e.type).join(','))
      assert.equal(events.filter(e => e.type === 'approval').length, mcp ? 3 : editing ? 2 : 1)
      const running = events.filter(e => e.type === 'tool' && e.text.endsWith(' · 执行中'))
      assert.equal(running.length, allow ? (editing ? 2 : 1) : 0, `${mode} 工具执行状态必须与实际授权一致`)
      const finished = events.filter(e => e.type === 'tool' && e.text.includes(' · 已完成')).map(e => e.text)
      const seconds = finished.map(line => / · 已完成 · ([0-9.]+)s$/.exec(line)?.[1]).filter(Boolean)
      const millis = finished.map(line => / · 已完成 · ([0-9]+)ms$/.exec(line)?.[1]).filter(Boolean)
      if (allow && mode === 'pi' && mcp) assert.ok(seconds.length === 1 && Number(seconds[0]) >= 1.2, `延迟 1.2 秒的工具应按秒显示：${finished.join(' | ')}`)
      else if (allow && mode === 'pi') assert.ok(millis.length === finished.length && !seconds.length, `不足 1 秒的耗时按毫秒显示：${finished.join(' | ')}`)
      else if (allow) assert.ok(finished.length && finished.every(line => !/ · [0-9.]+(ms|s)$/.test(line)), `Claude 拿不到耗时时不能编造：${finished.join(' | ')}`)
      if (allow) assert.equal(await readFile(output, 'utf8'), mcp ? 'hi' : 'edited-fixture')
      else await assert.rejects(readFile(output), {code:'ENOENT'})
      const path = output.slice(root.length + 1)
      assert.deepEqual(events.filter(e => e.type === 'diff').map(e => JSON.parse(e.text)), editing ? [
        {path,start:1,before:'',after:'approved-fixture',truncated:false},
        {path,start:1,before:'approved-fixture',after:'edited-fixture',truncated:false},
      ] : [])
      assert.equal(events.at(-1).type, 'done')
      const metrics = JSON.parse(events.find(e => e.type === 'metrics').text)
      console.log(mode, metrics)
      assert.equal(metrics.input, editing ? 60 : 30)
      assert.equal(metrics.output, editing ? 9 : 6)
      assert.equal(metrics.cache_read, editing ? 6 : 4)
      assert.equal(metrics.cache_write, editing ? 3 : 2)
      assert.equal(metrics.mcp, mcp ? 1 : 0)
      assert.equal(metrics.context_used, editing ? 33 : 23)
      if (mode === 'pi') assert.equal(metrics.context_limit, 64000)
      assert.equal(metrics.requests, editing ? 3 : 2, `${mode} 应覆盖本轮实际模型调用次数`)
      if (mode === 'pi') assert.equal(Object.hasOwn(metrics, 'cost'), false, '未配置模型价格时不能伪造费用')
      else assert.ok(typeof metrics.cost === 'number' && Number.isFinite(metrics.cost) && metrics.cost > 0, 'Claude 应上报 SDK 费用估算')
      assert.equal(events.find(e => e.type === 'usage').text, editing ? '60 输入 / 9 输出' : '30 输入 / 6 输出')
      assert.ok(!JSON.stringify(requests).includes('预览（未执行）'))
    }
  }
  await mkdir(join(root, '.claude'), {recursive:true})
  await writeFile(join(root, '.claude/settings.json'), JSON.stringify({env:{ANTHROPIC_BASE_URL:baseUrl}}))
  for (const provider of ['claude','codex']) {
    requests.length = 0
    const events = await run(provider, false, false, true)
    assert.equal(events.at(-1).type, 'error')
    assert.match(events.at(-1).text, /未配置/)
    assert.equal(requests.length, 0, '不能把环境中的 Key 发送给缺 Key 的配置服务')
  }
  // 仅启用用户级 <pi>/skills 定义，项目技能禁用，读取仍须逐次授权。
  await writeFile(join(pi, 'mcp.json'), JSON.stringify({mcpServers:{}}))
  const projectDir = join(root, 'skill-project')
  const userSkillDir = join(pi, 'skills/fixture-skill')
  const userSkill = join(userSkillDir, 'SKILL.md')
  const projectSkillDir = join(projectDir, '.pi/skills/project-skill')
  await mkdir(userSkillDir, {recursive:true})
  await mkdir(projectSkillDir, {recursive:true})
  await writeFile(userSkill, '---\nname: fixture-skill\ndescription: 合成用户技能\n---\nSKILL_BODY_MARKER\n')
  await writeFile(join(projectSkillDir, 'SKILL.md'), '---\nname: project-skill\ndescription: 合成项目技能\n---\nPROJECT_SKILL_BODY\n')
  mode = undefined
  skillFile = ''
  requests.length = 0
  await run('pi', false, false, false, undefined, projectDir)
  const noToolsPayload = JSON.stringify(requests[0].payload)
  assert.ok(!noToolsPayload.includes('fixture-skill') && !noToolsPayload.includes('project-skill'), '禁用工具时不能加载技能')
  for (const allow of [false, true]) {
    mode = 'pi-skill'
    skillFile = userSkill
    editing = false
    mcp = false
    requests.length = 0
    const events = await run('pi', true, allow, false, undefined, projectDir)
    assert.equal(events.at(-1).type, 'done')
    assert.equal(events.filter(e => e.type === 'approval').length, 1, '读取真实技能定义需逐次授权')
    const first = JSON.stringify(requests[0].payload)
    assert.ok(first.includes('fixture-skill') && first.includes(userSkill), '未启用用户级技能')
    assert.ok(!first.includes('project-skill') && !first.includes('PROJECT_SKILL_BODY'), '项目技能未被禁用')
    const second = JSON.stringify(requests[1].payload)
    if (allow) assert.ok(second.includes('SKILL_BODY_MARKER'), '授权后未读到真实技能定义')
    else assert.ok(!second.includes('SKILL_BODY_MARKER') && second.includes('未获本次操作授权'), '拒绝授权后仍读到技能定义')
  }
  // 合成 Pi RPC：只验证压缩事件转发，不发起模型请求。
  const fakePiDir = join(root, 'fake-pi-bin')
  await mkdir(fakePiDir, {recursive:true})
  await writeFile(join(fakePiDir, 'pi'), `#!/usr/bin/env node
const { createInterface } = require('node:readline')
const out = line => process.stdout.write(JSON.stringify(line) + '\\n')
createInterface({ input: process.stdin }).on('line', raw => {
  let msg
  try { msg = JSON.parse(raw) } catch { return }
  if (msg.type === 'get_state') return out({ id: msg.id, type: 'response', success: true, data: { sessionId: 'fake-session', model: { provider: 'fixture', id: 'vision' }, thinkingLevel: 'off' } })
  if (msg.type === 'get_session_stats') return out({ id: msg.id, type: 'response', success: true, data: { tokens: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }, assistantMessages: 0, contextUsage: { tokens: 0, contextWindow: 64000 } } })
  if (msg.type !== 'prompt') return
  out({ id: msg.id, type: 'response', success: true, data: { disposition: 'started' } })
  setTimeout(() => {
    out({ type: 'compaction_start', reason: 'threshold' })
    out({ type: 'compaction_end', reason: 'threshold', result: { summary: '合成压缩摘要 **加粗**', firstKeptEntryId: 'kept-secret-id', tokensBefore: 123, estimatedTokensAfter: 45, details: { modifiedFiles: ['secret-path'] } }, aborted: false, willRetry: false })
    out({ type: 'compaction_end', reason: 'manual', aborted: false, willRetry: false, errorMessage: '失败细节不得转发' })
    out({ type: 'compaction_end', reason: 'threshold', result: { summary: '界'.repeat(6000) + '尾' }, aborted: false, willRetry: false })
    out({ type: 'turn_start' })
    out({ type: 'message_update', assistantMessageEvent: { type: 'text_delta', delta: 'OK' } })
    out({ type: 'message_end', message: { role: 'assistant', content: [{ type: 'text', text: 'OK' }], stopReason: 'stop' } })
    out({ type: 'agent_settled' })
  }, 10)
})
`, {mode: 0o755})
  {
    mode = undefined
    requests.length = 0
    const events = await run('pi', false, false, false, undefined, root, {PATH: `${fakePiDir}:${process.env.PATH}`})
    console.log('pi compaction', events.map(e => e.type).join(','))
    assert.equal(events.at(-1).type, 'done')
    const steps = events.filter(e => e.type === 'step').map(e => e.text)
    assert.ok(steps.includes('上下文压缩完成') && steps.includes('上下文压缩未完成'), `压缩阶段步骤缺失：${steps.join(' | ')}`)
    const summaries = events.filter(e => e.type === 'compaction_summary')
    assert.equal(summaries.length, 2, `只应转发两次成功压缩的摘要：${JSON.stringify(summaries)}`)
    for (const e of summaries) assert.deepEqual(Object.keys(e).sort(), ['text', 'type'], '事件只保留 {type,text} 形状')
    assert.equal(summaries[0].text, '合成压缩摘要 **加粗**')
    assert.ok(Buffer.byteLength(summaries[1].text, 'utf8') <= 16 * 1024, `摘要超过 16 KiB：${Buffer.byteLength(summaries[1].text, 'utf8')}`)
    assert.equal([...summaries[1].text].filter(c => c === '界').length, 5461, '应按 UTF-8 字节上限截断到码点边界')
    assert.ok(!summaries[1].text.endsWith('尾'))
    const wire = JSON.stringify(events)
    for (const secret of ['kept-secret-id', 'tokensBefore', 'secret-path', '失败细节不得转发']) {
      assert.ok(!wire.includes(secret), `压缩元数据或失败详情不应转发：${secret}`)
    }
  }
  // 真实 Pi 配置存在旧版 apiKeys 且无 auth.json 时，隔离运行也不能迁移或创建用户文件。
  const legacyPi = join(root, 'legacy-pi')
  const legacySettings = JSON.stringify({defaultProvider: 'fixture', defaultModel: 'vision', apiKeys: {fixture: 'legacy-key'}})
  await mkdir(legacyPi, {recursive:true})
  await writeFile(join(legacyPi, 'models.json'), await readFile(join(pi, 'models.json'), 'utf8'))
  await writeFile(join(legacyPi, 'settings.json'), legacySettings)
  mode = undefined
  skillFile = ''
  requests.length = 0
  const legacyEvents = await run('pi', false, false, false, undefined, root, {PI_CODING_AGENT_DIR: legacyPi})
  assert.equal(legacyEvents.at(-1).type, 'error')
  assert.equal(await readFile(join(legacyPi, 'settings.json'), 'utf8'), legacySettings, '隔离运行改写了真实 settings.json')
  await assert.rejects(readFile(join(legacyPi, 'auth.json')), {code:'ENOENT'}, '隔离运行在真实目录创建了 auth.json')
  assert.deepEqual((await readdir(legacyPi)).sort(), ['models.json', 'settings.json'], '隔离运行在真实目录留下了额外文件')
  const modelsSandbox = join(root, 'models-sandbox')
  await mkdir(modelsSandbox)
  const modelEvents = await listModels(modelsSandbox, {PI_CODING_AGENT_DIR: legacyPi})
  assert.equal(modelEvents.at(-1).type, 'done')
  const modelNames = modelEvents.filter(e => e.type === 'model').map(e => e.text)
  assert.ok(modelNames.includes('fixture/vision') && modelNames.includes('fixture/priced'), `隔离模型列表缺少配置模型：${modelNames.join(',')}`)
  assert.equal(await readFile(join(legacyPi, 'settings.json'), 'utf8'), legacySettings, '读取模型改写了真实 settings.json')
  await assert.rejects(readFile(join(legacyPi, 'auth.json')), {code:'ENOENT'}, '读取模型在真实目录创建了 auth.json')
  assert.deepEqual((await readdir(legacyPi)).sort(), ['models.json', 'settings.json'], '读取模型在真实目录留下了额外文件')
} finally {server.close()}
