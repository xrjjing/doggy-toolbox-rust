// Claude 本机 CLI 的 Pre/PostToolUse 钩子：把工具事件交给桥接进程逐次审批并回传判断。
import http from 'node:http'

const event = JSON.parse(await new Promise(resolve => {
  let input = ''
  process.stdin.setEncoding('utf8')
  process.stdin.on('data', chunk => { input += chunk })
  process.stdin.on('end', () => resolve(input || '{}'))
}) || '{}')

function deny() {
  if (event.hook_event_name === 'PreToolUse') {
    process.stdout.write(JSON.stringify({ hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'deny' } }))
  } else {
    process.stdout.write('{}')
  }
}

const url = new URL(process.env.DOGGY_HOOK_URL)
if (url.protocol !== 'http:' || !['127.0.0.1', 'localhost'].includes(url.hostname)) {
  deny()
} else {
  const body = JSON.stringify({ event })
  const req = http.request({
    hostname: url.hostname,
    port: url.port,
    path: url.pathname,
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'content-length': Buffer.byteLength(body),
      'x-doggy-token': process.env.DOGGY_HOOK_TOKEN || '',
    },
  }, res => {
    let data = ''
    res.setEncoding('utf8')
    res.on('data', chunk => { data += chunk })
    res.on('end', () => process.stdout.write(res.statusCode === 200 && data ? data : '{}'))
  })
  req.on('error', deny)
  req.end(body)
}
