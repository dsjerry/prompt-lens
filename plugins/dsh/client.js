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
    const TOP_ROW_STYLE = {
      display: 'flex',
      alignItems: 'center',
      justifyContent: 'space-between',
      gap: 8,
      marginBottom: 6,
    }
    const HEAD_STYLE = {
      fontSize: 'var(--dsh-content-font-size-secondary, 12px)',
      color: 'var(--dsw-alias-label-secondary, rgba(128,128,128,0.9))',
      flex: '1 1 auto',
      minWidth: 0,
    }
    const COPY_BUTTON_STYLE = {
      flex: '0 0 auto',
      cursor: 'pointer',
      border: '1px solid var(--dsw-alias-border-l1, rgba(128,128,128,0.3))',
      borderRadius: 'var(--dsw-radius-sm, 6px)',
      background: 'transparent',
      color: 'var(--dsw-alias-label-secondary, rgba(128,128,128,0.9))',
      fontSize: 'var(--dsh-content-font-size-secondary, 12px)',
      lineHeight: 1.4,
      padding: '2px 8px',
    }
    const TITLE_STYLE = {
      fontWeight: 600,
      marginBottom: 4,
    }
    const ERROR_COLOR = 'var(--dsw-alias-state-error-primary, #d14343)'
    const PLAIN_STYLE = { whiteSpace: 'pre-wrap', margin: 0 }
    // DSH 0.4 的 MarkdownText 要求显式传入 labels（代码围栏与脚注文案）。
    // 保持同一对象引用，避免 MarkdownText 的流式渲染缓存因每次渲染换身份而失效。
    const MARKDOWN_LABELS = {
      code: {
        copyLabel: '复制',
        copiedLabel: '已复制',
        toolbarLabels: { codeLabel: '代码', wrapLabel: '自动换行', unwrapLabel: '不换行' },
      },
      footnotes: '脚注',
    }

    // 优先 navigator.clipboard.writeText，失败时退到 execCommand，再不行静默忽略。
    function legacyCopy(value) {
      try {
        if (typeof document === 'undefined' || typeof document.createElement !== 'function') return false
        const body = document.body || document.documentElement
        if (!body || typeof body.appendChild !== 'function') return false
        const area = document.createElement('textarea')
        area.value = value
        area.setAttribute('readonly', '')
        area.style.position = 'fixed'
        area.style.top = '-1000px'
        area.style.opacity = '0'
        body.appendChild(area)
        if (typeof area.select === 'function') area.select()
        const ok = typeof document.execCommand === 'function' ? document.execCommand('copy') : false
        if (typeof body.removeChild === 'function') body.removeChild(area)
        return !!ok
      } catch {
        return false
      }
    }

    function copyText(text) {
      const value = typeof text === 'string' ? text : String(text == null ? '' : text)
      if (!value) return false
      try {
        const nav = globalThis.navigator
        const clipboard = nav && nav.clipboard
        if (clipboard && typeof clipboard.writeText === 'function') {
          const result = clipboard.writeText(value)
          if (result && typeof result.catch === 'function') result.catch(() => { legacyCopy(value) })
          return true
        }
      } catch { /* 落到降级路径 */ }
      return legacyCopy(value)
    }

    // node 即会话里的 command 节点：{ name, args, outcome: { kind, text } | null }
    function PromptLensCommandRow({ node }) {
      const outcome = node?.outcome
      const running = outcome === null || outcome === undefined
      const error = outcome?.kind === 'error'
      const text = typeof outcome?.text === 'string' ? outcome.text : ''
      const lines = text.split('\n')
      const title = (lines[0] || '').trim()
      const body = lines.slice(1).join('\n').trim()

      // 现有测试桩只提供 useState/useEffect 的最小实现，这里防御式调用保持兼容
      const stateHook = typeof react.useState === 'function' ? react.useState(false) : [false, () => {}]
      const copied = Boolean(stateHook && stateHook[0])
      const setCopied = stateHook && typeof stateHook[1] === 'function' ? stateHook[1] : () => {}
      if (typeof react.useEffect === 'function') {
        react.useEffect(() => {
          if (!copied) return undefined
          try {
            if (typeof setTimeout !== 'function') return undefined
            const timer = setTimeout(() => { try { setCopied(false) } catch { /* 忽略 */ } }, 1500)
            return () => clearTimeout(timer)
          } catch {
            return undefined
          }
        }, [copied])
      }
      const handleCopy = () => {
        if (!text) return
        copyText(text)
        try { setCopied(true) } catch { /* 忽略 */ }
      }

      const head = `prompt-lens${node?.args ? ` ${node.args}` : ''}${running ? ' · 运行中…' : error ? ' · 失败' : ''}`
      const copyButton = !running && text
        ? jsxRuntime.jsx('button', {
            key: 'copy',
            type: 'button',
            onClick: handleCopy,
            'aria-label': copied ? '已复制' : '复制结果',
            title: '复制结果',
            style: COPY_BUTTON_STYLE,
            children: copied ? '已复制' : '复制',
          })
        : null

      const topRowChildren = [jsxRuntime.jsx('div', { key: 'head', style: HEAD_STYLE, children: head })]
      if (copyButton) topRowChildren.push(copyButton)
      const children = [jsxRuntime.jsx('div', { key: 'top', style: TOP_ROW_STYLE, children: topRowChildren })]
      if (!running) {
        if (title) children.push(jsxRuntime.jsx('div', { key: 'title', style: { ...TITLE_STYLE, ...(error ? { color: ERROR_COLOR } : {}) }, children: title }))
        if (body) {
          children.push(
            MarkdownText
              ? jsxRuntime.jsx(MarkdownText, { key: 'body', text: body, labels: MARKDOWN_LABELS, variant: 'body' })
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
    exports.copyText = copyText
    return module.exports
  },
})
