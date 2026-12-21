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
  const result = await registered[0].handler({ rawInput: '', signal: { aborted: true } })
  assert.equal(result.kind, 'error')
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
