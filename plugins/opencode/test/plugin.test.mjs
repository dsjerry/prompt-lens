import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { test } from 'node:test'

import defaultDescriptor, { PromptLensPlugin, setupPromptLensV2 } from '../index.js'

function tempDir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'prompt-lens-opencode-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  return dir
}

function readJsonl(file) {
  return fs
    .readFileSync(file, 'utf8')
    .split(/\r?\n/)
    .filter((line) => line.trim())
    .map((line) => JSON.parse(line))
}

function withEnv(t, key, value) {
  const prev = process.env[key]
  process.env[key] = value
  t.after(() => {
    if (prev === undefined) delete process.env[key]
    else process.env[key] = prev
  })
}

async function emit(hooks, event) {
  await hooks.event({ event })
}

test('默认导出描述符可用于 OpenCode V2，具名导出为 V1 工厂', () => {
  assert.equal(defaultDescriptor.id, 'prompt-lens-opencode')
  assert.equal(defaultDescriptor.server, PromptLensPlugin)
  assert.equal(typeof PromptLensPlugin, 'function')
})

test('事件写入 inbox：字段完整、文件名安全化、路径脱敏、同轮去重', async (t) => {
  const home = tempDir(t)
  withEnv(t, 'PROMPT_LENS_HOME', home)
  const sid = 'ses/abc 123'
  const hooks = await PromptLensPlugin({ directory: '/Users/alice/Workspace/demo', client: {} })

  await emit(hooks, {
    type: 'session.created',
    properties: { info: { id: sid, directory: '/Users/alice/Workspace/demo' } },
  })
  await emit(hooks, {
    type: 'message.updated',
    properties: { sessionID: sid, info: { id: 'msg_u1', role: 'user', sessionID: sid } },
  })
  await emit(hooks, {
    type: 'message.part.updated',
    properties: {
      sessionID: sid,
      part: {
        id: 'prt_u1',
        messageID: 'msg_u1',
        type: 'text',
        text: '改一下 /Users/alice/Workspace/demo/src/lib.rs',
      },
    },
  })
  await emit(hooks, {
    type: 'message.updated',
    properties: { sessionID: sid, info: { id: 'msg_a1', role: 'assistant', sessionID: sid } },
  })
  await emit(hooks, {
    type: 'message.part.updated',
    properties: {
      sessionID: sid,
      part: {
        id: 'prt_a1',
        messageID: 'msg_a1',
        type: 'text',
        text: '先看一下 /Users/alice/Workspace/demo/src/lib.rs',
      },
    },
  })
  // 同一 part 的后续事件是完整快照：应覆盖而不是拼接
  await emit(hooks, {
    type: 'message.part.updated',
    properties: {
      sessionID: sid,
      part: {
        id: 'prt_a1',
        messageID: 'msg_a1',
        type: 'text',
        text: '已修改 /Users/alice/Workspace/demo/src/lib.rs，并保存。',
      },
    },
  })
  await emit(hooks, {
    type: 'message.part.updated',
    properties: {
      sessionID: sid,
      part: {
        id: 'prt_tool_1',
        messageID: 'msg_a1',
        type: 'tool',
        tool: 'edit',
        callID: 'call_1',
        state: { status: 'completed' },
      },
    },
  })
  // 与 part 同 callID 的 hook 不应重复计数
  await hooks['tool.execute.after'](
    { tool: 'edit', sessionID: sid, callID: 'call_1', args: {} },
    { output: 'ok' },
  )
  // V2 hook 名 + 失败状态
  await hooks['tool.after'](
    { name: 'bash', key: 'call_2', sessionID: sid, input: {} },
    { status: 'error', error: 'exit 1' },
  )
  await emit(hooks, { type: 'session.idle', properties: { sessionID: sid } })
  // 重复 idle 不应重复写入
  await emit(hooks, { type: 'session.idle', properties: { sessionID: sid } })

  const inboxDir = path.join(home, 'inbox')
  assert.deepEqual(fs.readdirSync(inboxDir), ['ses_abc_123.jsonl'])
  const file = path.join(inboxDir, 'ses_abc_123.jsonl')
  const lines = readJsonl(file)
  assert.equal(lines.length, 1)
  const ev = lines[0]

  assert.deepEqual(Object.keys(ev), [
    'ts',
    'sessionId',
    'source',
    'project',
    'cwd',
    'turn',
    'userPrompt',
    'assistantText',
    'toolCalls',
    'toolErrors',
    'durationMs',
  ])
  assert.ok(Number.isInteger(ev.ts) && ev.ts > 0)
  assert.equal(ev.sessionId, sid)
  assert.equal(ev.source, 'opencode')
  assert.equal(ev.project, 'demo')
  assert.equal(ev.cwd, '~/Workspace/demo')
  assert.equal(ev.turn, 1)
  assert.equal(ev.userPrompt, '改一下 ~/Workspace/demo/src/lib.rs')
  assert.equal(ev.assistantText, '已修改 ~/Workspace/demo/src/lib.rs，并保存。')
  assert.doesNotMatch(JSON.stringify(ev), /\/Users\/alice/)
  assert.equal(ev.toolCalls, 2)
  assert.equal(ev.toolErrors, 1)
  assert.ok(ev.durationMs === null || typeof ev.durationMs === 'number')

  // 第二轮：新用户消息触发新一轮，session.status=idle 也算轮次结束
  await emit(hooks, {
    type: 'message.updated',
    properties: { sessionID: sid, info: { id: 'msg_u2', role: 'user', sessionID: sid } },
  })
  await emit(hooks, {
    type: 'message.part.updated',
    properties: {
      sessionID: sid,
      part: { id: 'prt_u2', messageID: 'msg_u2', type: 'text', text: '再加一个测试' },
    },
  })
  await emit(hooks, {
    type: 'session.status',
    properties: { sessionID: sid, status: { type: 'idle' } },
  })

  const after = readJsonl(file)
  assert.equal(after.length, 2)
  assert.equal(after[1].turn, 2)
  assert.equal(after[1].userPrompt, '再加一个测试')
  assert.equal(after[1].toolCalls, 0)
  assert.equal(after[1].toolErrors, 0)
})

test('realtime=false 时不写 inbox', async (t) => {
  const home = tempDir(t)
  withEnv(t, 'PROMPT_LENS_HOME', home)
  const hooksFalse = await PromptLensPlugin({ directory: '/Users/alice/Workspace/demo' }, { realtime: false })
  const hooksCtx = await PromptLensPlugin({
    directory: '/Users/alice/Workspace/demo',
    config: { realtime: false },
  })

  for (const hooks of [hooksFalse, hooksCtx]) {
    await emit(hooks, {
      type: 'session.created',
      properties: { info: { id: 'ses_off', directory: '/Users/alice/Workspace/demo' } },
    })
    await emit(hooks, {
      type: 'message.updated',
      properties: { sessionID: 'ses_off', info: { id: 'm1', role: 'user' } },
    })
    await emit(hooks, {
      type: 'message.part.updated',
      properties: {
        sessionID: 'ses_off',
        part: { id: 'p1', messageID: 'm1', type: 'text', text: 'hello' },
      },
    })
    await emit(hooks, { type: 'session.idle', properties: { sessionID: 'ses_off' } })
  }

  assert.equal(fs.existsSync(path.join(home, 'inbox')), false)
})

test('config.inbox 可覆盖 inbox 目录（优先于 PROMPT_LENS_HOME）', async (t) => {
  const envHome = tempDir(t)
  const customInbox = path.join(tempDir(t), 'custom-inbox')
  withEnv(t, 'PROMPT_LENS_HOME', envHome)
  const hooks = await PromptLensPlugin(
    { directory: '/Users/alice/Workspace/custom' },
    { inbox: customInbox },
  )

  await emit(hooks, {
    type: 'session.created',
    properties: { info: { id: 'ses_custom', directory: '/Users/alice/Workspace/custom' } },
  })
  await emit(hooks, {
    type: 'message.updated',
    properties: { sessionID: 'ses_custom', info: { id: 'm1', role: 'user' } },
  })
  await emit(hooks, {
    type: 'message.part.updated',
    properties: {
      sessionID: 'ses_custom',
      part: { id: 'p1', messageID: 'm1', type: 'text', text: '写个测试' },
    },
  })
  await emit(hooks, { type: 'session.idle', properties: { sessionID: 'ses_custom' } })

  const file = path.join(customInbox, 'ses_custom.jsonl')
  assert.ok(fs.existsSync(file), '应写到 config.inbox 指定的目录')
  assert.equal(fs.existsSync(path.join(envHome, 'inbox')), false)
  const lines = readJsonl(file)
  assert.equal(lines.length, 1)
  assert.equal(lines[0].project, 'custom')
  assert.equal(lines[0].userPrompt, '写个测试')
})

test('坏事件与畸形参数不抛错，dispose 也吞错', async (t) => {
  const inbox = path.join(tempDir(t), 'inbox')
  const hooks = await PromptLensPlugin({}, { inbox })

  const throwingEvent = { type: 'message.part.updated' }
  Object.defineProperty(throwingEvent, 'properties', {
    get() {
      throw new Error('boom')
    },
  })

  await assert.doesNotReject(async () => {
    await hooks.event(null)
    await hooks.event(undefined)
    await hooks.event(42)
    await hooks.event({})
    await hooks.event({ type: '' })
    await hooks.event({ event: null })
    await hooks.event({ event: { type: 'message.part.updated', properties: null } })
    await hooks.event({ event: { type: 'session.created', properties: { info: null } } })
    await hooks.event({ event: throwingEvent })
    await hooks.event({ event: { type: 'session.idle', properties: {} } })
    await hooks['tool.execute.after'](null, null)
    await hooks['tool.after'](undefined, undefined)
    await hooks['tool.execute.after']({ sessionID: 'x' }, { status: 'error' })
    await hooks['chat.message'](null, null)
    await hooks['tool.before'](null, null)
    await hooks.dispose()
  })
})

test('兼容 V2 流式事件与 data 字段形状', async (t) => {
  const inbox = path.join(tempDir(t), 'inbox')
  const hooks = await PromptLensPlugin(
    { directory: '/Users/alice/Workspace/v2demo' },
    { inbox },
  )

  // 直接传 event（不带 { event } 包装），以及 properties/data 两种载荷
  await hooks.event({
    type: 'session.created',
    properties: { info: { id: 'ses_v2', directory: '/Users/alice/Workspace/v2demo' } },
  })
  await hooks.event({
    type: 'session.next.prompt.admitted',
    properties: { sessionID: 'ses_v2', messageID: 'm1', prompt: { text: '实现功能' } },
  })
  await hooks.event({
    type: 'session.next.text.started',
    properties: { sessionID: 'ses_v2', assistantMessageID: 'a1' },
  })
  await hooks.event({
    type: 'session.next.text.delta',
    properties: { sessionID: 'ses_v2', assistantMessageID: 'a1', delta: '正在' },
  })
  await hooks.event({
    type: 'session.next.text.delta',
    properties: { sessionID: 'ses_v2', assistantMessageID: 'a1', delta: '处理' },
  })
  await hooks.event({
    type: 'session.text.ended',
    data: { sessionID: 'ses_v2', assistantMessageID: 'a1', ordinal: 0, text: '正在处理完成' },
  })
  await hooks.event({
    type: 'session.tool.failed',
    properties: { sessionID: 'ses_v2', id: 'tool_1', assistantMessageID: 'a1' },
  })
  await hooks.event({
    type: 'session.ended',
    properties: { sessionID: 'ses_v2' },
  })

  const file = path.join(inbox, 'ses_v2.jsonl')
  assert.ok(fs.existsSync(file))
  const lines = readJsonl(file)
  assert.equal(lines.length, 1)
  const ev = lines[0]
  assert.equal(ev.sessionId, 'ses_v2')
  assert.equal(ev.project, 'v2demo')
  assert.equal(ev.cwd, '~/Workspace/v2demo')
  assert.equal(ev.turn, 1)
  assert.equal(ev.userPrompt, '实现功能')
  assert.equal(ev.assistantText, '正在处理完成')
  assert.equal(ev.toolCalls, 1)
  assert.equal(ev.toolErrors, 1)
})

test('V2 setup(ctx)：真实 v2.4.5 入口注册 prompt/tool hook 并订阅事件写 inbox', async (t) => {
  const home = tempDir(t)
  withEnv(t, 'PROMPT_LENS_HOME', home)

  const hooksRegistered = {}
  const pending = []
  const waiters = []
  let closed = false
  const push = (ev) => {
    if (waiters.length > 0) waiters.shift()({ value: ev, done: false })
    else pending.push(ev)
  }
  const close = () => {
    closed = true
    while (waiters.length > 0) waiters.shift()({ done: true })
  }
  const ctx = {
    app: { name: 'cli', version: '2.4.5' },
    location: { directory: '/Users/alice/Workspace/v2demo', project: { name: 'v2prod' } },
    options: {},
    session: {
      hook: async (name, cb) => {
        hooksRegistered[`session:${name}`] = cb
        return { dispose: () => { hooksRegistered[`session:${name}:disposed`] = true } }
      },
    },
    tool: {
      hook: async (name, cb) => {
        hooksRegistered[`tool:${name}`] = cb
        return { dispose: () => { hooksRegistered[`tool:${name}:disposed`] = true } }
      },
    },
    event: {
      subscribe: (opts) => {
        hooksRegistered.subscribeSignal = opts?.signal
        if (opts?.signal) {
          opts.signal.addEventListener('abort', close, { once: true })
        }
        return {
          [Symbol.asyncIterator]() {
            return {
              next() {
                if (pending.length > 0) return Promise.resolve({ value: pending.shift(), done: false })
                if (closed) return Promise.resolve({ done: true })
                return new Promise((resolve) => waiters.push(resolve))
              },
              return() {
                close()
                return Promise.resolve({ done: true })
              },
            }
          },
        }
      },
    },
  }

  assert.equal(typeof defaultDescriptor.setup, 'function')
  assert.equal(defaultDescriptor.setup, setupPromptLensV2)
  const dispose = await setupPromptLensV2(ctx)
  assert.equal(typeof hooksRegistered['session:prompt'], 'function')
  assert.equal(typeof hooksRegistered['tool:execute.after'], 'function')
  assert.ok(hooksRegistered.subscribeSignal instanceof AbortSignal)

  const sid = 'ses_v2real'
  const emit = async (ev) => {
    push(ev)
    await new Promise((r) => setTimeout(r, 5))
  }

  // prompt 由 ctx.session.hook('prompt') 提供真实 v2 形状
  await hooksRegistered['session:prompt']({
    sessionID: sid,
    messageID: 'msg_u1',
    prompt: { text: '只回复 OK，不要调用工具', files: [] },
    delivery: 'steer',
  })
  await emit({ type: 'session.execution.started', data: { sessionID: sid } })
  await emit({ type: 'session.text.started', data: { sessionID: sid, assistantMessageID: 'msg_a1', ordinal: 0 } })
  await emit({ type: 'session.text.delta', data: { sessionID: sid, assistantMessageID: 'msg_a1', ordinal: 0, delta: 'O' } })
  await emit({ type: 'session.text.delta', data: { sessionID: sid, assistantMessageID: 'msg_a1', ordinal: 0, delta: 'K' } })
  await emit({ type: 'session.text.ended', data: { sessionID: sid, assistantMessageID: 'msg_a1', ordinal: 0, text: 'OK' } })
  // 工具 hook 与事件流同 id，应去重只算一次
  await hooksRegistered['tool:execute.after']({
    sessionID: sid,
    messageID: 'msg_a1',
    id: 'call_1',
    tool: 'read',
    status: 'completed',
    input: {},
    result: { output: 'ok' },
  })
  await emit({ type: 'session.tool.success', data: { sessionID: sid, assistantMessageID: 'msg_a1', id: 'call_1', content: [] } })
  await hooksRegistered['tool:execute.after']({
    sessionID: sid,
    messageID: 'msg_a1',
    id: 'call_2',
    tool: 'bash',
    status: 'error',
    input: {},
    error: { message: 'exit 1' },
  })
  await emit({ type: 'session.execution.succeeded', data: { sessionID: sid } })

  const file = path.join(home, 'inbox', `${sid}.jsonl`)
  for (let i = 0; i < 100 && !fs.existsSync(file); i += 1) {
    await new Promise((r) => setTimeout(r, 5))
  }
  assert.ok(fs.existsSync(file), 'V2 setup 应写入 inbox jsonl')
  const lines = readJsonl(file)
  assert.equal(lines.length, 1)
  const ev = lines[0]
  assert.deepEqual(Object.keys(ev), [
    'ts',
    'sessionId',
    'source',
    'project',
    'cwd',
    'turn',
    'userPrompt',
    'assistantText',
    'toolCalls',
    'toolErrors',
    'durationMs',
  ])
  assert.equal(ev.sessionId, sid)
  assert.equal(ev.source, 'opencode')
  assert.equal(ev.project, 'v2prod')
  assert.equal(ev.cwd, '~/Workspace/v2demo')
  assert.equal(ev.turn, 1)
  assert.equal(ev.userPrompt, '只回复 OK，不要调用工具')
  assert.equal(ev.assistantText, 'OK')
  assert.equal(ev.toolCalls, 2)
  assert.equal(ev.toolErrors, 1)
  assert.equal(typeof ev.durationMs, 'number')

  await dispose()
  assert.equal(hooksRegistered.subscribeSignal.aborted, true)
  assert.equal(hooksRegistered['session:prompt:disposed'], true)
  assert.equal(hooksRegistered['tool:execute.after:disposed'], true)
})
