import assert from 'node:assert/strict'
import fs from 'node:fs'
import { test } from 'node:test'

// 用桩替代 DSH 渲染端的模块表，验证 client.js 注册的 key 与渲染结构。
// 真正的视觉效果只能在 DSH 里看（完全退出再打开 DSH 后 /prompt-lens here）。
let loadCount = 0
async function loadClient({ withPrimitives = true } = {}) {
  let definition = null
  globalThis.window = {
    __ModuleLoader__: { load: (d) => { definition = d } },
  }
  const react = {
    useMemo: (fn) => fn(),
    useState: (v) => [v, () => {}],
    useCallback: (fn) => fn,
    useRef: (v) => ({ current: v }),
    useEffect: () => {},
  }
  const jsx = (type, props) => ({ type, props })
  const modules = {
    react,
    'react/jsx-runtime': { jsx, jsxs: jsx, Fragment: 'Fragment' },
  }
  if (withPrimitives) modules['@deepseek-ai/dsh-client-ui-primitives/client'] = { MarkdownText: 'MarkdownText' }
  // 每次用新的 query 让 ESM 重新执行模块（否则第二次 import 会命中缓存）
  const url = new URL(`../client.js?load=${++loadCount}`, import.meta.url)
  await import(url.href)
  assert.ok(definition, 'client.js 应向 __ModuleLoader__ 注册自己')
  const mod = definition.factory((id) => {
    if (!(id in modules)) throw new Error(`module not found: ${id}`)
    return modules[id]
  })
  let registered = null
  const ctx = {
    slots: {
      inject: (name, fn) => fn(),
      register: (options, component) => { registered = { options, component }; return () => {} },
    },
  }
  mod.apply(ctx)
  return { definition, mod, registered }
}

// 在桩元素树里找指定 type 的节点
function find(node, type) {
  if (!node || typeof node !== 'object') return null
  if (node.type === type) return node
  for (const child of [].concat(node.props?.children ?? [])) {
    const hit = find(child, type)
    if (hit) return hit
  }
  return null
}
function texts(node) {
  if (node == null) return ''
  if (typeof node === 'string') return node
  if (typeof node === 'number') return String(node)
  if (Array.isArray(node)) return node.map(texts).join('')
  return texts(node.props?.children ?? '')
}

test('客户端渲染器注册到 conversation.chat.commandview，key 为 prompt-lens', async () => {
  const { mod, registered } = await loadClient()
  assert.deepEqual(mod.inject, ['slots'])
  assert.equal(registered.options.name, 'conversation.chat.commandview')
  assert.equal(registered.options.key, 'prompt-lens')
})

test('client.js 注册 id 与 package.json 包名一致，满足 DSH 0.4 client-modules 契约', async () => {
  const pkg = JSON.parse(fs.readFileSync(new URL('../package.json', import.meta.url), 'utf8'))
  const { definition } = await loadClient()
  assert.equal(definition.id, pkg.name)
  assert.equal(pkg.dsh.client.platform, 'web')
  assert.ok(pkg.dsh.client.inject.includes('@deepseek-ai/dsh-client-ui-chat'))
  assert.ok(pkg.dsh.client.inject.includes('@deepseek-ai/dsh-client-ui-primitives'))
  assert.equal(pkg.exports['./client'], './client.js')
})

test('结果渲染为展开的富文本卡片：标题 + markdown 正文，不折叠', async () => {
  const { registered } = await loadClient()
  const node = {
    name: 'prompt-lens',
    args: 'here',
    outcome: { kind: 'success', text: 'PromptLens · 当前项目 demo\n会话 2 · 轮次 14\n\n按项目\n- demo：14 轮 · 返工率 0%\n\n主要问题\n1. 问题 A' },
  }
  const tree = registered.component({ node })
  assert.equal(tree.props['data-state'], 'ok')
  assert.match(texts(tree), /prompt-lens here/)
  const markdown = find(tree, 'MarkdownText')
  assert.ok(markdown, '正文应交给 MarkdownText 渲染')
  assert.equal(markdown.props.text, '会话 2 · 轮次 14\n\n按项目\n- demo：14 轮 · 返工率 0%\n\n主要问题\n1. 问题 A')
  // DSH 0.4 的 MarkdownText 要求显式 labels（0.3 也会忽略多余属性）
  assert.equal(markdown.props.variant, 'body')
  assert.equal(markdown.props.labels.code.copyLabel, '复制')
  assert.equal(markdown.props.labels.code.copiedLabel, '已复制')
  assert.equal(markdown.props.labels.code.toolbarLabels.codeLabel, '代码')
  assert.equal(markdown.props.labels.footnotes, '脚注')
  assert.ok(texts(tree).includes('PromptLens · 当前项目 demo'), '第一行应作为标题')
})

test('运行中与失败状态', async () => {
  const { registered } = await loadClient()
  const running = registered.component({ node: { name: 'prompt-lens', args: null, outcome: null } })
  assert.equal(running.props['data-state'], 'running')
  assert.match(texts(running), /运行中/)
  const failed = registered.component({ node: { name: 'prompt-lens', args: 'x', outcome: { kind: 'error', text: '没有找到二进制' } } })
  assert.equal(failed.props['data-state'], 'error')
  assert.match(texts(failed), /没有找到二进制/)
})

test('拿不到 primitives 时退化为纯文本块，不报错', async () => {
  const { registered } = await loadClient({ withPrimitives: false })
  const tree = registered.component({ node: { name: 'prompt-lens', args: null, outcome: { kind: 'success', text: '标题\n正文' } } })
  assert.equal(find(tree, 'MarkdownText'), null)
  assert.match(texts(tree), /正文/)
})

function withNavigator(t, value) {
  const original = Object.getOwnPropertyDescriptor(globalThis, 'navigator')
  Object.defineProperty(globalThis, 'navigator', { configurable: true, writable: true, value })
  t.after(() => {
    if (original) Object.defineProperty(globalThis, 'navigator', original)
    else delete globalThis.navigator
  })
}

test('结果卡片提供复制按钮：优先 clipboard.writeText，复制结果文本', async (t) => {
  const calls = []
  withNavigator(t, { clipboard: { writeText: async (text) => { calls.push(text) } } })
  const { registered } = await loadClient()
  const node = {
    name: 'prompt-lens',
    args: 'rules claude',
    outcome: {
      kind: 'success',
      text: 'PromptLens · 规则片段（claude）\n已写入：/tmp/rules-claude.md\n\n- 先复述需求\n- 补充验收测试',
    },
  }
  const tree = registered.component({ node })
  const button = find(tree, 'button')
  assert.ok(button, '结果卡片应渲染复制按钮')
  assert.match(texts(button), /复制/)
  assert.equal(button.props.type, 'button')
  button.props.onClick()
  await Promise.resolve()
  assert.equal(calls.length, 1)
  assert.equal(calls[0], node.outcome.text)
  // 规则/建议卡片仍保留 MarkdownText 渲染
  assert.ok(find(tree, 'MarkdownText'))
  // 运行中不显示复制按钮
  const running = registered.component({ node: { name: 'prompt-lens', args: null, outcome: null } })
  assert.equal(find(running, 'button'), null)
})

test('复制失败静默降级：无 clipboard 或 writeText 拒绝时不抛错', async (t) => {
  const { registered } = await loadClient()
  const node = {
    name: 'prompt-lens',
    args: 'suggest',
    outcome: { kind: 'success', text: 'PromptLens · 最近一轮建议\n\n1. 先复述需求' },
  }

  withNavigator(t, {})
  const noClipboard = registered.component({ node })
  assert.doesNotThrow(() => find(noClipboard, 'button').props.onClick())

  withNavigator(t, { clipboard: { writeText: () => Promise.reject(new Error('denied')) } })
  const rejected = registered.component({ node })
  assert.doesNotThrow(() => find(rejected, 'button').props.onClick())
  await Promise.resolve()
  await Promise.resolve()
})
