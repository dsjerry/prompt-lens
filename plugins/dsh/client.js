// PromptLens 的 DSH 客户端渲染器。
//
// DSH 对斜杠命令结果默认用「通用命令卡片」：纯文本、多行时默认折叠（CommandStatusRow
// 里 expanded 初始为 false），宿主插件改不了。但 chat 视图在渲染命令行时会按命令名分发
// `conversation.chat.commandview` 插槽（keyed by command name），没被注册的 key 才落到通用
// 卡片。这里注册 key = 'prompt-lens'，把结果渲染成始终展开的富文本卡片。
//
// 文件格式与 DSH 自带的 ui-* 包一致：由 dsh-client-modules 以 /plugins/<包名>/client.js
// 加载，经 window.__ModuleLoader__.load 执行；factory 内是 CJS，require 只能拿平台模块
// 表里登记过的模块（react、react/jsx-runtime、各 client-ui 包）。写法参考
// @deepseek-ai/dsh-client-ui-agent-team 的 TeamCommandRow。

window.__ModuleLoader__.load({
  id: '@local/dsh-prompt-lens',
  factory: (require) => {
    const module = { exports: {} }
    const exports = module.exports
    Object.defineProperty(exports, Symbol.toStringTag, { value: 'Module' })

    const react = require('react')
    const jsxRuntime = require('react/jsx-runtime')
    // 没有 primitives（极端情况）就退化为纯文本块，不影响其它功能
    let MarkdownText = null
    try {
      MarkdownText = require('@deepseek-ai/dsh-client-ui-primitives/client').MarkdownText
    } catch {
      MarkdownText = null
    }

    const inject = ['slots']

    // 主题变量与 DSH 自带组件保持一致，找不到时用中性色兜底
    const CARD_STYLE = {
      margin: '6px 0',
      padding: '10px 14px',
      border: '1px solid var(--dsw-alias-border-l1, rgba(128,128,128,0.3))',
      borderRadius: 'var(--dsw-radius-lg, 10px)',
      color: 'var(--dsw-alias-label-primary, inherit)',
      fontSize: 'var(--dsh-content-font-size, 14px)',
      lineHeight: '1.6',
      overflowWrap: 'anywhere',
      maxWidth: '100%',
    }
    const HEAD_STYLE = {
      fontSize: 'var(--dsh-content-font-size-secondary, 12px)',
      color: 'var(--dsw-alias-label-secondary, rgba(128,128,128,0.9))',
      marginBottom: 6,
    }
    const TITLE_STYLE = {
      fontWeight: 600,
      marginBottom: 4,
    }
    const ERROR_COLOR = 'var(--dsw-alias-state-error-primary, #d14343)'
    const PLAIN_STYLE = { whiteSpace: 'pre-wrap', margin: 0 }

    // node 即会话里的 command 节点：{ name, args, outcome: { kind, text } | null }
    function PromptLensCommandRow({ node }) {
      const outcome = node?.outcome
      const running = outcome === null || outcome === undefined
      const error = outcome?.kind === 'error'
      const text = typeof outcome?.text === 'string' ? outcome.text : ''
      const lines = text.split('\n')
      const title = (lines[0] || '').trim()
      const body = lines.slice(1).join('\n').trim()

      const head = `prompt-lens${node?.args ? ` ${node.args}` : ''}${running ? ' · 运行中…' : error ? ' · 失败' : ''}`

      const children = [jsxRuntime.jsx('div', { key: 'head', style: HEAD_STYLE, children: head })]
      if (!running) {
        if (title) children.push(jsxRuntime.jsx('div', { key: 'title', style: { ...TITLE_STYLE, ...(error ? { color: ERROR_COLOR } : {}) }, children: title }))
        if (body) {
          children.push(
            MarkdownText
              ? jsxRuntime.jsx(MarkdownText, { key: 'body', text: body, variant: 'body' })
              : jsxRuntime.jsx('div', { key: 'body', style: PLAIN_STYLE, children: body }),
          )
        }
        if (!text) children.push(jsxRuntime.jsx('div', { key: 'state', style: { ...(error ? { color: ERROR_COLOR } : {}) }, children: error ? '命令失败' : '完成' }))
      }
      return jsxRuntime.jsx('div', { style: CARD_STYLE, 'data-state': running ? 'running' : error ? 'error' : 'ok', children })
    }

    function apply(ctx) {
      ctx.slots.inject('conversation.chat.commandview', () =>
        ctx.slots.register({ name: 'conversation.chat.commandview', key: 'prompt-lens' }, PromptLensCommandRow),
      )
    }

    exports.apply = apply
    exports.inject = inject
    exports.PromptLensCommandRow = PromptLensCommandRow
    return module.exports
  },
})
