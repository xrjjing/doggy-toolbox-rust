// Pi 本机进程内的审批扩展：只转发审批与差异事件，不读写文件。
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { approveTool, finishChange } from './permissions.mjs'

const DIFF_PREFIX = 'DOGGY_DIFF:'

function loadServers() {
  try {
    const dir = process.env.PI_CODING_AGENT_DIR
    if (!dir) return {}
    const data = JSON.parse(readFileSync(join(dir, 'mcp.json'), 'utf8'))
    return data?.mcpServers && typeof data.mcpServers === 'object' ? data.mcpServers : {}
  } catch {
    return {}
  }
}

export default function (pi) {
  const servers = loadServers()
  // 只放行 Pi 实际加载的用户技能定义文件，读取仍需逐次授权。
  const skillFiles = () => pi.getCommands().flatMap(c =>
    c.source === 'skill' && c.sourceInfo?.path ? [c.sourceInfo.path] : [])
  pi.on('tool_call', async (event, ctx) => {
    const allow = await approveTool(
      event.toolName,
      event.input,
      text => ctx.ui.confirm('工具授权', String(text)),
      servers,
      skillFiles(),
      event.toolCallId,
    )
    if (!allow) return { block: true, reason: '未获本次操作授权' }
    ctx.ui.notify('DOGGY_TOOL:' + JSON.stringify({ id: event.toolCallId, name: event.toolName }), 'info')
  })
  pi.on('tool_result', async (event, ctx) => {
    if (event.toolName !== 'write' && event.toolName !== 'edit') return
    await finishChange(event.toolCallId, !event.isError, (type, text) => {
      if (type === 'diff') ctx.ui.notify(DIFF_PREFIX + text, 'info')
    })
  })
}
