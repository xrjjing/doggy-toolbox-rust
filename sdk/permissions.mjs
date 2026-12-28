import { constants } from 'node:fs'
import { lstat, open, realpath } from 'node:fs/promises'
import { dirname, isAbsolute, relative, resolve, sep } from 'node:path'

// 桥接进程只处理一轮。并发调用逐一展示，不缓存授权；取消和超时连同队列一起拒绝。
export function approvals(signal, send) {
  let queue = Promise.resolve(), pending
  function reply(allow) {
    if (!pending) return false
    pending(allow === true)
    pending = undefined
    return true
  }
  signal.addEventListener('abort', () => reply(false), {once:true})
  function ask(text) {
    queue = queue.then(() => {
      if (signal.aborted) return false
      return new Promise(resolve => { pending = resolve; send('approval', text) })
    })
    return queue
  }
  return {ask, reply}
}

const safeName = /^[\w.-]{1,128}$/
const unsafeText = /[\p{Cc}\p{Cf}]|(?:token|api[_-]?key|password|authorization|secret|bearer|sk-[a-z0-9]{8}|https?:\/\/[^/]*@|\?\w+=)/iu
const visible = text => text.length <= 500 && !unsafeText.test(text)

// 仅显式批准的用户级 stdio 服务能启动。环境值只供服务使用，不显示、不作为命令行参数。
export async function approvedServers(entries, ask) {
  const approved = Object.create(null)
  for (const [name, server] of Object.entries(entries || {})) {
    if (!server || server.enabled === false || server.disabled || server.url || server.cwd || !safeName.test(name) || !visible(name)) continue
    const {command, args = [], env = {}} = server
    if (typeof command !== 'string' || !command || (!isAbsolute(command) && !safeName.test(command)) ||
        !Array.isArray(args) || args.some(a => typeof a !== 'string' || !visible(a)) ||
        Object.values(env).some(v => typeof v !== 'string' || v.startsWith('!') || v.includes('$'))) continue
    const launch = JSON.stringify([command, ...args])
    if (!visible(launch)) continue
    if (await ask(`启动本机 MCP 服务 ${name}（仅本轮，可访问本机资源；调用工具仍需逐次授权，请只允许可信服务）\n${launch}`)) {
      approved[name] = {command, args, env}
    }
  }
  return approved
}

const actions = {read:'读取文件', write:'写入或覆盖文件', edit:'修改文件', ls:'列出目录', grep:'搜索内容', find:'查找文件', glob:'查找文件'}
// 对已存在的目标核对真实路径；新文件仅允许在已有目录中新建，不跟随悬空链接。
async function target(path, create) {
  if (!path || typeof path !== 'string' || /^(?:~|@|file:)/.test(path) || !visible(path)) return
  const file = resolve(path)
  try {
    const stat = await lstat(file)
    if (stat.isSymbolicLink() || !(stat.isFile() || stat.isDirectory()) || (stat.isFile() && stat.nlink !== 1)) return
    if (await realpath(file) !== file) return
  } catch (e) {
    if (!create || e.code !== 'ENOENT' || await realpath(dirname(file)) !== dirname(file)) return
  }
  return file
}

const changes = new Map()
const maxFileBytes = 1024 * 1024
const secretPath = /(?:^|\/)(?:\.env(?:\..*)?|\.ssh|\.aws|\.gnupg|\.kube|\.npmrc|\.netrc|\.pypirc|\.git|auth\.json|credentials?(?:\..*)?|id_(?:rsa|dsa|ecdsa|ed25519).*|.*\.(?:key|pem|p12|pfx|kdbx|jks|gpg))(?:\/|$)/i
const secretText = /-----BEGIN [^\n]{0,64}PRIVATE KEY|\b(?:bearer\s+\S+|sk-[\w-]{8,}|(?:AKIA|ASIA)[A-Z0-9]{16}|gh[pousr]_[\w-]{12,})|(?:token|api[_-]?key|password|passwd|authorization|secret|private[_-]?key|credential)\b["']?\s*[:=]\s*\S|\b[\w+.-]{1,32}:\/\/[^/\s]*@|[?&][\w.-]+=/iu
function hidden(text) {
  if (Buffer.byteLength(text) > maxFileBytes) return '文件超过 1 MiB'
  if (/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(text.replace(/\r?\n|\t/g, ''))) return '二进制或含控制字符'
  if (secretText.test(text)) return '可能含敏感内容'
}

// 预览只读项目内已核准的普通文件。对疑似凭证不打开，过大或不可安全显示时仍由用户决定是否执行。
async function snapshot(file, path, create) {
  if (secretPath.test(path)) return {reason:'可能是敏感文件'}
  let stat
  try { stat = await lstat(file) } catch (e) {
    if (create && e.code === 'ENOENT') return {text:''}
    throw e
  }
  if (!stat.isFile() || stat.nlink !== 1) throw Error()
  if (stat.size > maxFileBytes) return {reason:'文件超过 1 MiB'}
  const handle = await open(file, constants.O_RDONLY | constants.O_NOFOLLOW)
  try {
    const current = await handle.stat()
    if (current.ino !== stat.ino || current.dev !== stat.dev || current.nlink !== 1 || await realpath(file) !== file) throw Error()
    const {buffer, bytesRead} = await handle.read(Buffer.alloc(stat.size + 1), 0, stat.size + 1, 0)
    if (bytesRead !== stat.size) throw Error()
    let text
    try { text = new TextDecoder('utf-8', {fatal:true}).decode(buffer.subarray(0, bytesRead)) }
    catch { return {reason:'非 UTF-8 文本'} }
    const reason = hidden(text)
    return reason ? {reason} : {text}
  } finally { await handle.close() }
}

// 只取首尾公共行之间的变化，按行、字符双重限长；不截断 Unicode 码点。
function fragment(before, after) {
  const lines = text => text ? text.split(/\r?\n/) : []
  const left = lines(before), right = lines(after)
  let offset = 0
  while (offset < left.length && left[offset] === right[offset]) offset++
  while (left.length > offset && right.length > offset && left.at(-1) === right.at(-1)) {
    left.pop()
    right.pop()
  }
  let truncated = false
  function excerpt(lines) {
    const text = lines.slice(offset, offset + 24).join('\n')
    if (!text && lines.length > offset) return '\\n'
    if (lines.length > offset + 24 || text.length > 1200) truncated = true
    return text.slice(0, 1200).replace(/[\uD800-\uDBFF]$/, '')
  }
  return {start:offset + 1, before:excerpt(left), after:excerpt(right), truncated}
}
function preview(op, input, before, claudeFile) {
  const edits = op === 'write' ? [{oldText:before.text, newText:input.content}] :
    claudeFile ? [{oldText:input.old_string, newText:input.new_string}] : input.edits
  if (!Array.isArray(edits) || !edits.length) throw Error()
  let size = 0, reason = before.reason, text = ''
  for (const {oldText, newText} of edits) {
    size += Buffer.byteLength(newText)
    reason ||= hidden(newText) || hidden(oldText)
    if (reason || text.length > 3000) continue
    const diff = fragment(oldText, newText)
    text += `\n- ${diff.before.replaceAll('\n', '\n- ')}\n+ ${diff.after.replaceAll('\n', '\n+ ')}`
    if (diff.truncated) text += '\n…（已截断）'
  }
  const all = op === 'edit' && claudeFile && input.replace_all
  const detail = `（${op === 'edit' ? '替换文本 ' : ''}${size} 字节${all ? '，替换全部' : ''}）`
  if (reason) return {text:`${detail}\n无法展示差异：${reason}`}
  if (text.length > 3000) text = text.slice(0, 3000).toWellFormed() + '\n…（已截断）'
  return {text:`${detail}\n预览（未执行）${text}`, canShow:true}
}

// 按工具调用 ID 配对。成功回调只重读获批文件，不取 SDK 的结果文本，不把预览当执行结果。
export async function finishChange(id, success, send) {
  const change = changes.get(id)
  changes.delete(id)
  if (!success || !change) return
  const {file, path, before} = change
  try {
    if (await target(file, false) !== file) return
    const after = await snapshot(file, path, false)
    if (after.text !== undefined && after.text !== before) send('diff', JSON.stringify({path, ...fragment(before, after.text)}))
  } catch { /* 读回失败不能改变 SDK 的执行结果，也不能泄露路径或错误原文。 */ }
}

export async function approveTool(name, input, ask, servers, skills = [], id) {
  try {
    if (!safeName.test(name) || !visible(name) || !input || typeof input !== 'object') return false
    if (name.startsWith('mcp__')) {
      const server = Object.keys(servers).find(server => name.startsWith(`mcp__${server}__`))
      if (!server) return false
      const args = JSON.stringify(input)
      if (!visible(args)) return false
      return await ask(`调用 MCP 服务 ${server} 的工具 ${name}（仅本次）\n${args}`)
    }
    const op = name.toLowerCase()
    if (!Object.hasOwn(actions, op)) return false
    // 只核准 SDK 实际消费的字段；拒绝双路径，不能让展示目标与落盘目标不一致。
    const fileTool = ['read', 'write', 'edit'].includes(op)
    const claudeFile = op !== name && fileTool
    if (Object.hasOwn(input, claudeFile ? 'path' : 'file_path')) return false
    const path = claudeFile ? input.file_path : input.path ?? (fileTool ? undefined : '.')
    // Claude 在隔离目录运行，拒绝它相对于该目录解析的目标。
    if (!path || (op !== name && !isAbsolute(path))) return false
    const file = await target(path, op === 'write')
    if (!file || !(file === process.cwd() || file.startsWith(process.cwd() + sep) || (op === 'read' && skills.includes(file)))) return false
    const pattern = input.pattern ?? ''
    if (typeof pattern !== 'string' || !visible(pattern) || (['glob','find'].includes(op) && (isAbsolute(pattern) || pattern.split('/').includes('..')))) return false
    if (op !== 'write' && op !== 'edit') {
      const detail = pattern ? `\n匹配：${pattern}` : ''
      return await ask(`${actions[op]}：${file}${detail}`) && await target(path, false) === file
    }
    const local = relative(process.cwd(), file)
    if (!local || !visible(local)) return false
    const create = op === 'write'
    const before = await snapshot(file, local, create)
    const detail = preview(op, input, before, claudeFile)
    if (!await ask(`${actions[op]}：${local}${detail.text}`) || await target(path, create) !== file) return false
    if (before.text !== undefined && (await snapshot(file, local, create)).text !== before.text) return false
    if (id && detail.canShow) changes.set(id, {file, path:local, before:before.text})
    return true
  } catch { return false }
}
