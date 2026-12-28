import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { test } from 'node:test'

import { parseArgs, parseReportJson, renderReport, resolveBin } from '../index.js'

test('parseArgs 识别子命令与选项', () => {
  assert.deepEqual(parseArgs('here --project btviewer --since 7d'), { sub: 'here', opts: { since: '7d', project: 'btviewer', source: null, reviewer: null, sample: null } })
  assert.equal(parseArgs('review 3 --reviewer mock').opts.sample, 3)
  assert.equal(parseArgs('').sub, '')
  assert.equal(parseArgs('--since 30d').sub, '')
})

test('包清单声明兼容 DSH 0.3.0-rc.2 ~ 0.4.x（含 0.4.0-rc.1）', () => {
  const pluginPkg = JSON.parse(fs.readFileSync(new URL('../package.json', import.meta.url), 'utf8'))
  const npmPkg = JSON.parse(fs.readFileSync(new URL('../../../npm/cli/package.json', import.meta.url), 'utf8'))
  assert.equal(pluginPkg.engines.dsh, '>=0.3.0-rc.2 <0.5.0')
  assert.equal(npmPkg.engines.dsh, pluginPkg.engines.dsh)
  assert.deepEqual(pluginPkg.dsh.client.inject, [
    '@deepseek-ai/dsh-client-ui-chat',
    '@deepseek-ai/dsh-client-ui-primitives',
  ])
  assert.equal(pluginPkg.dsh.client.platform, 'web')
  assert.equal(pluginPkg.dsh.bundle.patch, './cordis.patch.yml')
  assert.equal(npmPkg.dsh.bundle.patch, './cordis.patch.yml')
})

test('parseReportJson 容忍前后多余文字', () => {
  assert.deepEqual(parseReportJson('噪声 {"summary":{"turns":1}} 尾巴'), { summary: { turns: 1 } })
  assert.equal(parseReportJson('not json'), null)
})

test('renderReport 输出概览、项目表、问题与报告路径', () => {
  const report = {
    summary: { sessions: 2, turns: 10, rework: 2, rework_rate: 0.2, tool_calls: 30, tool_errors: 3, tool_error_rate: 0.1, asked_clarification: 1, tokens_total: 123456, cache_hit_ratio: 0.98 },
    sources: [{ source: 'dsh', sessions: 2, turns: 10, rework: 2, tool_errors: 3, tokens_total: 123456 }],
    projects: [{ project: 'demo', turns: 10, rework_rate: 0.2, tool_error_rate: 0.1, main_attribution: '需求不清' }],
    attribution: [{ label: '需求不清', count: 2, ratio: 1 }],
    issues: ['问题 A'],
    advice: ['建议 A'],
    reviews: [],
    parse_errors: [],
  }
  const out = renderReport(report, { reportPath: '/tmp/r.md' })
  assert.equal(out.kind, 'success')
  assert.match(out.text, /轮次 10/)
  assert.match(out.text, /- demo：10 轮 · 返工率 20%/)
  assert.match(out.text, /归因：需求不清 2（100%）/)
  assert.match(out.text, /\/tmp\/r\.md/)
  // 不用 **粗体** 和 | 表格 |：纯文本卡片里会原样显示，markdown 渲染也用不上
  assert.doesNotMatch(out.text, /\*\*/)
  assert.doesNotMatch(out.text, /\| --- \|/)
})

test('config.bin 无效时回退到仓库或 PATH 里的二进制', () => {
  const resolved = resolveBin({ bin: '/nonexistent/prompt-lens' })
  // 本仓库已构建 release 时应能回退成功；未构建且未安装时才为 null
  if (resolved) assert.notEqual(resolved, '/nonexistent/prompt-lens')
})

test('apply 在 commands 服务出现时注册 /prompt-lens', async () => {
  const m = await import('../index.js')
  const registered = []
  const child = {
    effect(gen) {
      const it = gen()
      while (!it.next().done) { /* 把 yield 的清理函数跑完即可 */ }
    },
    commands: { register: (def) => { registered.push(def); return () => {} } },
  }
  const ctx = {
    effect(gen) { const it = gen(); it.next() },
    inject(deps, fn) { assert.deepEqual(deps, ['commands']); fn(child) },
  }
  m.apply(ctx, {})
  assert.equal(registered.length, 1)
  assert.equal(registered[0].name, 'prompt-lens')
  assert.equal(typeof registered[0].description, 'string')
  assert.match(registered[0].input.hint, /here\|all\|review/)
  // DSH 0.4 的 CommandInvocation：{ commandId, agent, rawInput, attachments, signal }
  const result = await registered[0].handler({ commandId: 'cmd-1', agent: {}, rawInput: '', attachments: [], signal: { aborted: true } })
  assert.equal(result.kind, 'error')
  assert.equal(result.text, 'Cancelled.')
})

test('here 能从 agent.session.header.cwd 这类嵌套结构里找到项目目录', async () => {
  const m = await import('../index.js')
  const def = m.createCommandDefinition({ timeoutMs: 60_000 })
  const result = await def.handler({
    rawInput: 'here',
    agent: { session: { header: { cwd: '/Users/dsjerry/Workspace/btviewer' }, id: 'x' } },
  })
  assert.equal(result.kind, 'success')
  assert.match(result.text, /项目 btviewer/)
})

test('here 在拿不到 header 时会用会话 id 回读 ~/.dsh/sessions 的会话头', async () => {
  const m = await import('../index.js')
  const home = os.homedir()
  const root = path.join(home, '.dsh', 'sessions')
  let sessionId = null
  for (const project of fs.readdirSync(root)) {
    for (const dir of fs.readdirSync(path.join(root, project))) {
      if (fs.existsSync(path.join(root, project, dir, 'session.v4.jsonl.zstd'))) {
        sessionId = dir.replace(/^session-/, '')
        break
      }
    }
    if (sessionId) break
  }
  if (!sessionId) return
  const cwd = m.cwdFromSessionFile(sessionId)
  assert.ok(cwd && path.isAbsolute(cwd), '应能从会话文件读出 cwd')
  const def = m.createCommandDefinition({ timeoutMs: 60_000 })
  const result = await def.handler({ rawInput: 'here', agent: { session: { id: sessionId } } })
  assert.equal(result.kind, 'success')
  assert.ok(result.text.includes(path.basename(cwd)))
})

test('resolveBin 优先使用 config.bin', (t) => {
  const fake = `/tmp/pl-fake-bin-${process.pid}`
  fs.writeFileSync(fake, '#!/bin/sh\n', { mode: 0o755 })
  t.after(() => fs.rmSync(fake, { force: true }))
  assert.equal(resolveBin({ bin: fake }), fake)
  assert.equal(resolveBin({ bin: '' }), resolveBin({}))
})

// ---------------------------------------------------------------------------
// M4：实时事件 → inbox、设置项、suggest / rules
// ---------------------------------------------------------------------------

function setEnv(t, updates) {
  const saved = new Map()
  for (const [key, value] of Object.entries(updates)) {
    saved.set(key, process.env[key])
    if (value === undefined) delete process.env[key]
    else process.env[key] = value
  }
  t.after(() => {
    for (const [key, value] of saved) {
      if (value === undefined) delete process.env[key]
      else process.env[key] = value
    }
  })
}

function makeTemp(t, prefix = 'pl-test-') {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  return dir
}

function shq(value) {
  return `'${String(value).replace(/'/g, `'\\''`)}'`
}

function writeFakeCli(t, body) {
  const dir = makeTemp(t, 'pl-bin-')
  const file = path.join(dir, 'prompt-lens')
  fs.writeFileSync(file, `#!/bin/sh\n${body}\n`, { mode: 0o755 })
  return { file, dir }
}

function createFakeHostCtx() {
  const listeners = []
  const ctx = {
    effect(gen) {
      const it = gen()
      let step = it.next()
      while (!step.done) step = it.next()
    },
    commands: { register: () => () => {} },
    on(name, fn) {
      listeners.push({ name, fn })
      return () => {
        const index = listeners.findIndex((entry) => entry.fn === fn)
        if (index >= 0) listeners.splice(index, 1)
      }
    },
  }
  return { ctx, listeners }
}

function turnFixture() {
  const events = [
    { type: 'turn/start', seq: 1, time: 1000, data: { turn: 1 } },
    {
      type: 'user/message',
      seq: 2,
      time: 1010,
      data: {
        role: 'user',
        source: { kind: 'user' },
        content: [{ type: 'text', text: '看看 /Users/dsjerry/private/demo/app.ts 为什么失败' }],
      },
    },
    {
      type: 'assistant/message',
      seq: 3,
      time: 1200,
      data: {
        turn: 1,
        step: 1,
        stream: [],
        message: {
          role: 'assistant',
          content: [
            { type: 'text', text: 'done' },
            { type: 'tool-call', id: 'c1', name: 'bash', arguments: '{}' },
          ],
        },
      },
    },
    { type: 'tool/call', seq: 4, time: 1300, data: { turn: 1, step: 1, callId: 'c1', name: 'bash', arguments: '{}' } },
    {
      type: 'tool/result',
      seq: 5,
      time: 1400,
      data: {
        turn: 1,
        step: 1,
        message: { role: 'tool', toolCallId: 'c1', isError: true, content: [{ type: 'text', text: 'boom' }] },
      },
    },
    { type: 'turn/end', seq: 6, time: 2500, data: { turn: 1, reason: { kind: 'completed' } } },
  ]
  const session = {
    id: 'sess/1:bad?x',
    header: { id: 'sess/1:bad?x', cwd: '/Users/dsjerry/Work/demo' },
    snapshotEvents: () => events,
  }
  return { events, session, endEvent: events[events.length - 1] }
}

test('turn/end 事件提取并写入 inbox：文件名安全化、字段完整、路径脱敏、重复事件去重', async (t) => {
  const m = await import('../index.js')
  const tmp = makeTemp(t)
  const root = path.join(tmp, 'plhome')
  const fakeHome = path.join(tmp, 'home')
  fs.mkdirSync(fakeHome, { recursive: true })
  setEnv(t, { PROMPT_LENS_HOME: root, HOME: fakeHome })

  const { events, session, endEvent } = turnFixture()
  // 即使当前 turn/end 还不在 snapshot 里，也应被补进去完成折叠
  session.snapshotEvents = () => events.slice(0, -1)

  const { ctx, listeners } = createFakeHostCtx()
  m.apply(ctx, {})
  const registered = listeners.filter((entry) => entry.name === 'session/event')
  assert.equal(registered.length, 1)

  registered[0].fn(session, endEvent)
  registered[0].fn(session, endEvent) // 同一事件重复送达只写一次

  const file = path.join(root, 'inbox', 'sess_1_bad_x.jsonl')
  assert.ok(fs.existsSync(file), 'inbox 文件名应只保留安全字符')
  const lines = fs.readFileSync(file, 'utf8').trim().split('\n')
  assert.equal(lines.length, 1)
  const record = JSON.parse(lines[0])
  assert.deepEqual(Object.keys(record), [
    'ts', 'sessionId', 'source', 'project', 'cwd', 'turn', 'userPrompt', 'assistantText', 'toolCalls', 'toolErrors', 'durationMs',
  ])
  assert.equal(record.ts, 2500)
  assert.equal(record.sessionId, 'sess/1:bad?x')
  assert.equal(record.source, 'dsh')
  assert.equal(record.project, 'demo')
  assert.equal(record.cwd, '/Users/dsjerry/Work/demo')
  assert.equal(record.turn, 1)
  assert.equal(record.toolCalls, 1)
  assert.equal(record.toolErrors, 1)
  assert.equal(record.durationMs, 1500)
  assert.match(record.userPrompt, /~\/private\/demo\/app\.ts/)
  assert.doesNotMatch(record.userPrompt, /\/Users\/dsjerry/)
  assert.equal(record.assistantText, 'done')
})

test('真实 DSH 0.3.0-rc.4 事件形状：只取 source.kind=user，忽略上下文/提醒注入', async () => {
  const m = await import('../index.js')
  // 字段形状依据本机 0.3.0-rc.4 会话与 --json 输出核对；内容为自造脱敏样例
  const nonUserKinds = [
    'time-context', 'runtime-context', 'skill-catalog', 'agent-instructions', 'tool-jobs',
    'retry', 'repeat-tool-reminder', 'user-approval', 'model-selection', 'ptc-mode',
  ]
  const header = {
    type: 'session',
    version: 4,
    id: 'session-00000000-0000-4000-8000-000000000001',
    createdAt: 1700000000000,
    cwd: '/Users/dsjerry/Work/demo',
    isSeeded: false,
    delegationDepth: 0,
  }
  const events = [
    { type: 'permission/preset', seq: 0, time: 900, data: { preset: 'read-only' } },
    { type: 'turn/start', seq: 1, time: 1000, data: { turn: 1 } },
    {
      type: 'user/message', seq: 2, time: 1010, surfaceOp: 'append',
      data: { content: [{ type: 'text', text: '看看 /Users/dsjerry/Work/demo/a.ts 为什么失败' }], source: { kind: 'user' }, role: 'user', id: 'm1' },
    },
    {
      type: 'user/message', seq: 3, time: 1011, surfaceOp: 'append',
      data: { content: [{ type: 'text', text: 'runtime context 噪声' }], source: { kind: 'runtime-context', form: 'snapshot', sections: [] }, role: 'user', id: 'm2' },
    },
    {
      type: 'user/message', seq: 4, time: 1012, surfaceOp: 'append',
      data: { content: [{ type: 'text', text: 'skill catalog 噪声' }], source: { kind: 'skill-catalog', entries: [] }, role: 'user', id: 'm3' },
    },
    {
      type: 'assistant/message', seq: 5, time: 1200, surfaceOp: 'append',
      data: {
        turn: 1,
        step: 1,
        message: {
          role: 'assistant',
          content: [
            { type: 'reasoning', text: 'thinking' },
            { type: 'text', text: 'done' },
            { type: 'tool-call', id: 'c1', name: 'bash', arguments: '{}' },
          ],
          source: { kind: 'model' },
          id: 'a1',
        },
        usage: { inputTokens: 10, outputTokens: 5, totalTokens: 15, cacheReadTokens: 2 },
        stream: [],
      },
    },
    { type: 'tool/call', seq: 6, time: 1300, data: { turn: 1, step: 1, callId: 'c1', name: 'bash', arguments: '{}' } },
    {
      type: 'tool/result', seq: 7, time: 1400,
      data: {
        turn: 1,
        step: 1,
        message: { role: 'tool', source: { kind: 'tool' }, toolCallId: 'c1', content: [{ type: 'text', text: 'boom' }], isError: true, id: 'tr1' },
        meta: { cwd: '/Users/dsjerry/Work/demo', truncated: false },
      },
    },
    { type: 'step/end', seq: 8, time: 1450, data: { turn: 1, step: 1 } },
    { type: 'turn/end', seq: 9, time: 2500, data: { turn: 1, reason: { kind: 'completed' } } },
    // 第二轮的 user/message 全是注入/提醒，没有 source.kind=user，不能把噪声当用户指令
    { type: 'turn/start', seq: 10, time: 3000, data: { turn: 2 } },
    ...nonUserKinds.map((kind, i) => ({
      type: 'user/message', seq: 11 + i, time: 3010 + i, surfaceOp: 'append',
      data: { content: [{ type: 'text', text: `${kind} 注入内容` }], source: { kind, form: 'snapshot' }, role: 'user', id: `n${i}` },
    })),
    { type: 'turn/end', seq: 30, time: 4000, data: { turn: 2, reason: { kind: 'error', error: { code: 'provider', message: 'boom' } } } },
    // 旧事件缺少 source.kind 时仍按消息本身回退
    { type: 'turn/start', seq: 31, time: 5000, data: { turn: 3 } },
    { type: 'user/message', seq: 32, time: 5010, data: { content: [{ type: 'text', text: ' legacy prompt ' }], role: 'user' } },
    { type: 'turn/end', seq: 33, time: 5500, data: { turn: 3, reason: { kind: 'completed' } } },
  ]
  const session = { id: header.id, header, snapshotEvents: () => events }

  const first = m.extractTurnRecord(session, events[9])
  assert.equal(first.sessionId, header.id)
  assert.equal(first.project, 'demo')
  assert.equal(first.cwd, header.cwd)
  assert.equal(first.turn, 1)
  assert.equal(first.userPrompt, '看看 ~/Work/demo/a.ts 为什么失败')
  assert.equal(first.assistantText, 'done')
  assert.equal(first.toolCalls, 1)
  assert.equal(first.toolErrors, 1)
  assert.equal(first.durationMs, 1500)
  assert.equal(first.ts, 2500)

  const second = m.extractTurnRecord(session, events[events.length - 4])
  assert.equal(second.turn, 2)
  assert.equal(second.userPrompt, '')
  assert.equal(second.durationMs, 1000)

  const third = m.extractTurnRecord(session, events[events.length - 1])
  assert.equal(third.turn, 3)
  assert.equal(third.userPrompt, 'legacy prompt')
})

test('真实 DSH 0.4.0-rc.1 事件形状：source.kind 过滤与 turn/end 折叠仍兼容', async () => {
  const m = await import('../index.js')
  // 字段形状依据本机 DSH 0.4.0-rc.1 实际会话日志与 dsh-session 类型声明核对；内容为自造脱敏样例
  const header = {
    type: 'session',
    version: 4,
    id: 'session-00000000-0000-4000-8000-000000000002',
    createdAt: 1798119072504,
    cwd: '/Users/dsjerry/Work/dsh-040-demo',
    isSeeded: false,
    delegationDepth: 0,
    agentPreset: 'standard',
  }
  const events = [
    { type: 'turn/start', seq: 11, time: 1798119072504, data: { turn: 1 } },
    {
      type: 'user/message', seq: 16, time: 1798119072516, surfaceOp: 'append',
      data: {
        content: [{ type: 'text', text: 'The user changed the approval policy' }],
        source: { kind: 'user-approval' }, role: 'user', id: 'm1',
      },
    },
    {
      type: 'user/message', seq: 17, time: 1798119072517, surfaceOp: 'append',
      data: {
        content: [{ type: 'text', text: '在 /Users/dsjerry/Work/dsh-040-demo 里修复构建' }],
        source: { kind: 'user', rpcId: 'rpc-1', clientTimeZone: 'Asia/Shanghai' }, role: 'user', id: 'm2',
      },
    },
    {
      type: 'user/message', seq: 18, time: 1798119072517, surfaceOp: 'append',
      data: {
        content: [{ type: 'text', text: '<system-reminder>runtime context</system-reminder>' }],
        source: { kind: 'runtime-context', form: 'snapshot', sections: [] }, role: 'user', id: 'm3',
      },
    },
    {
      type: 'assistant/message', seq: 28, time: 1798119074458, surfaceOp: 'append',
      data: {
        turn: 1,
        step: 1,
        message: {
          role: 'assistant',
          content: [
            { type: 'reasoning', text: 'thinking' },
            { type: 'text', text: '已修复构建。' },
            { type: 'tool-call', id: 'call_1', name: 'bash', arguments: '{}' },
          ],
          source: { kind: 'model', provider: 'demo', model: 'demo-model' },
          id: 'a1',
        },
        stream: [],
      },
    },
    { type: 'tool/call', seq: 29, time: 1798119074460, data: { turn: 1, step: 1, callId: 'call_1', name: 'bash', arguments: '{}' } },
    {
      type: 'tool/result', seq: 34, time: 1798119074669, surfaceOp: 'append',
      data: {
        turn: 1,
        step: 1,
        message: {
          role: 'tool',
          source: { kind: 'tool', callId: 'call_1' },
          toolCallId: 'call_1',
          content: [{ type: 'text', text: 'boom' }],
          isError: true,
          id: 'tr1',
        },
        error: { name: 'ToolError', code: 'EXIT_1', reason: 'command failed' },
      },
    },
    { type: 'step/end', seq: 35, time: 1798119074669, data: { turn: 1, step: 1 } },
    { type: 'turn/end', seq: 135, time: 1798119152377, data: { turn: 1, reason: { kind: 'completed' } } },
  ]
  const session = { id: header.id, header, snapshotEvents: () => events }
  const record = m.extractTurnRecord(session, events[events.length - 1])
  assert.equal(record.sessionId, header.id)
  assert.equal(record.project, 'dsh-040-demo')
  assert.equal(record.cwd, header.cwd)
  assert.equal(record.turn, 1)
  assert.equal(record.userPrompt, '在 ~/Work/dsh-040-demo 里修复构建')
  assert.equal(record.assistantText, '已修复构建。')
  assert.equal(record.toolCalls, 1)
  assert.equal(record.toolErrors, 1)
  assert.equal(record.durationMs, 1798119152377 - 1798119072504)
  assert.equal(record.ts, 1798119152377)
})

test('realtime=false 不注册监听也不写 inbox；宿主没有事件 API 时安静跳过', async (t) => {
  const m = await import('../index.js')
  const tmp = makeTemp(t)
  setEnv(t, { PROMPT_LENS_HOME: path.join(tmp, 'plhome'), HOME: path.join(tmp, 'home') })

  const { ctx, listeners } = createFakeHostCtx()
  m.apply(ctx, { realtime: false })
  assert.equal(listeners.length, 0)
  assert.equal(fs.existsSync(path.join(tmp, 'plhome', 'inbox')), false)

  const silentCtx = {
    effect(gen) {
      const it = gen()
      let step = it.next()
      while (!step.done) step = it.next()
    },
  }
  assert.doesNotThrow(() => m.apply(silentCtx, {}))
  assert.equal(m.extractTurnRecord({ header: { id: 'x' } }, { type: 'turn/start', time: 1, data: { turn: 1 } }), null)
})

test('review 透传 config.reviewer / sample / since，显式参数优先', async (t) => {
  const m = await import('../index.js')
  const tmp = makeTemp(t)
  setEnv(t, { PROMPT_LENS_HOME: path.join(tmp, 'plhome'), HOME: path.join(tmp, 'home') })
  const log = path.join(tmp, 'args.log')
  const out = path.join(tmp, 'review.json')
  fs.writeFileSync(
    out,
    JSON.stringify({
      summary: {
        sessions: 1,
        turns: 1,
        rework: 0,
        rework_rate: 0,
        tool_calls: 0,
        tool_errors: 0,
        tool_error_rate: 0,
        asked_clarification: 0,
        tokens_total: 0,
        cache_hit_ratio: null,
      },
      reviews: [],
    }),
  )
  const cli = writeFakeCli(t, `printf '%s\\n' "$*" >> ${shq(log)}\ncat ${shq(out)}\n`)
  const def = m.createCommandDefinition({ bin: cli.file, reviewer: 'codex', sample: 7, since: '7d', timeoutMs: 5000 })

  const first = await def.handler({ rawInput: 'review' })
  assert.equal(first.kind, 'success')
  const second = await def.handler({ rawInput: 'review 2 --reviewer mock' })
  assert.equal(second.kind, 'success')

  const calls = fs.readFileSync(log, 'utf8').trim().split('\n')
  assert.equal(calls.length, 2)
  assert.match(calls[0], /--sample 7/)
  assert.match(calls[0], /--reviewer codex/)
  assert.match(calls[0], /--since 7d/)
  assert.match(calls[1], /--sample 2/)
  assert.match(calls[1], /--reviewer mock/)
})

test('suggest 渲染最近一轮建议；CLI 不支持时给出清晰提示', async (t) => {
  const m = await import('../index.js')
  const tmp = makeTemp(t)
  setEnv(t, { PROMPT_LENS_HOME: path.join(tmp, 'plhome'), HOME: path.join(tmp, 'home') })
  const log = path.join(tmp, 'args.log')
  const out = path.join(tmp, 'suggest.json')
  fs.writeFileSync(
    out,
    JSON.stringify({
      sessionId: 's1',
      source: 'dsh',
      project: 'demo',
      ts: 123,
      suggestions: ['先复述需求再动手', '补充验收标准'],
    }),
  )
  const okCli = writeFakeCli(t, `printf '%s\\n' "$*" >> ${shq(log)}\ncat ${shq(out)}\n`)
  const okDef = m.createCommandDefinition({ bin: okCli.file, timeoutMs: 5000 })
  const result = await okDef.handler({ rawInput: 'suggest' })
  assert.equal(result.kind, 'success')
  assert.match(result.text, /PromptLens · 最近一轮建议/)
  assert.match(result.text, /会话 s1 · 来源 dsh · 项目 demo/)
  assert.match(result.text, /1\. 先复述需求再动手/)
  assert.match(result.text, /2\. 补充验收标准/)
  assert.match(fs.readFileSync(log, 'utf8'), /suggest --json/)

  const badCli = writeFakeCli(t, `echo "error: unrecognized subcommand 'suggest'" >&2\nexit 2\n`)
  const badDef = m.createCommandDefinition({ bin: badCli.file, timeoutMs: 5000 })
  const bad = await badDef.handler({ rawInput: 'suggest' })
  assert.equal(bad.kind, 'error')
  assert.match(bad.text, /不支持 suggest/)
})

test('rules 优先 --json 取规则并写入 reports；json 失败回退纯文本调用', async (t) => {
  const m = await import('../index.js')
  const tmp = makeTemp(t)
  const root = path.join(tmp, 'plhome')
  setEnv(t, { PROMPT_LENS_HOME: root, HOME: path.join(tmp, 'home') })
  const log = path.join(tmp, 'args.log')
  const jsonOut = path.join(tmp, 'rules.json')
  const plainOut = path.join(tmp, 'rules.txt')
  fs.writeFileSync(jsonOut, JSON.stringify({ rules: ['先复述需求再动手', '改动前先看测试'] }))
  fs.writeFileSync(plainOut, '- 规则甲\n- 规则乙\n')

  const cli = writeFakeCli(
    t,
    `printf '%s\\n' "$*" >> ${shq(log)}\ncase " $* " in\n  *" --json "*) cat ${shq(jsonOut)} ;;\n  *) cat ${shq(plainOut)} ;;\nesac\n`,
  )
  const def = m.createCommandDefinition({ bin: cli.file, timeoutMs: 5000 })
  const result = await def.handler({ rawInput: 'rules claude' })
  assert.equal(result.kind, 'success')
  assert.match(result.text, /规则片段（claude）/)
  assert.match(result.text, /先复述需求再动手/)
  assert.match(result.text, /改动前先看测试/)
  assert.match(fs.readFileSync(log, 'utf8'), /rules --format claude --json/)
  const claudeFile = path.join(root, 'reports', 'rules-claude.md')
  assert.ok(fs.existsSync(claudeFile))
  assert.match(fs.readFileSync(claudeFile, 'utf8'), /- 先复述需求再动手/)

  const fallbackCli = writeFakeCli(
    t,
    `printf '%s\\n' "$*" >> ${shq(log)}\ncase " $* " in\n  *" --json "*) echo "error: unrecognized subcommand 'rules'" >&2; exit 2 ;;\n  *) cat ${shq(plainOut)} ;;\nesac\n`,
  )
  const fallbackDef = m.createCommandDefinition({ bin: fallbackCli.file, timeoutMs: 5000 })
  const fallback = await fallbackDef.handler({ rawInput: 'rules dsh' })
  assert.equal(fallback.kind, 'success')
  assert.match(fallback.text, /规则甲/)
  const dshFile = path.join(root, 'reports', 'rules-dsh.md')
  assert.ok(fs.existsSync(dshFile))
  assert.match(fs.readFileSync(dshFile, 'utf8'), /- 规则甲/)

  const bad = await def.handler({ rawInput: 'rules nope' })
  assert.equal(bad.kind, 'error')
  assert.match(bad.text, /未知规则格式/)
})
