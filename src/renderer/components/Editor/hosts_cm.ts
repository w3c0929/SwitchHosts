/**
 * CodeMirror 6 extensions for the hosts editor:
 *   - viewport-aware syntax highlighter that reuses `hl-comment` / `hl-ip` / `hl-error`
 *     CSS classes via Decoration.line / Decoration.mark
 *   - line-number gutter with mousedown handler for toggle-comment
 *   - theme bound to existing --swh-editor-* CSS variables (so dark/light switches
 *     for free without compartment reconfigure)
 *   - history + default keymap, no Tab binding (preserves accessibility focus nav)
 */

import {
  Compartment,
  EditorState,
  type Extension,
  RangeSetBuilder,
} from '@codemirror/state'
import {
  crosshairCursor,
  Decoration,
  type DecorationSet,
  drawSelection,
  EditorView,
  rectangularSelection,
  keymap,
  lineNumbers,
  ViewPlugin,
  type ViewUpdate,
} from '@codemirror/view'
import { defaultKeymap, history, historyKeymap } from '@codemirror/commands'
import { markdown } from '@codemirror/lang-markdown'
import { search, searchKeymap } from '@codemirror/search'
import { isHostsCommentLine, isValidHostsLine } from './hosts_highlight'
import { commentLinks } from './hosts_links'

const IP_RE = /^(\s*)([\w.:%]+)/

// CodeMirror 搜索面板的短语（面板内部的按钮/复选框/占位符文案）。
// 目前仅提供中文；其它语言回退到 CodeMirror 默认的英文文案。
const SEARCH_PHRASES_ZH: Record<string, string> = {
  Find: '查找',
  Replace: '替换',
  next: '下一个',
  previous: '上一个',
  all: '全部',
  'match case': '区分大小写',
  regexp: '正则',
  'by word': '全词',
  replace: '替换',
  'replace all': '全部替换',
  close: '关闭',
  'Go to line': '跳转到行',
  go: '跳转',
  'current match': '当前匹配',
  'on line': '位于行',
  'replaced match on line $': '已替换第 $ 行的匹配',
  'replaced $ matches': '已替换 $ 处匹配',
}

const SEARCH_PHRASES_ZH_HANT: Record<string, string> = {
  Find: '尋找',
  Replace: '取代',
  next: '下一個',
  previous: '上一個',
  all: '全部',
  'match case': '區分大小寫',
  regexp: '正規表示式',
  'by word': '全字比對',
  replace: '取代',
  'replace all': '全部取代',
  close: '關閉',
  'Go to line': '跳至行',
  go: '跳至',
  'current match': '目前符合',
  'on line': '位於行',
  'replaced match on line $': '已取代第 $ 行的符合',
  'replaced $ matches': '已取代 $ 處符合',
}

export function searchPhrasesForLocale(
  locale?: string,
): Record<string, string> | undefined {
  if (!locale) return undefined
  if (locale === 'zh' || locale === 'cn' || locale === 'zh-CN') return SEARCH_PHRASES_ZH
  if (locale === 'zh_hant' || locale === 'zh-TW') return SEARCH_PHRASES_ZH_HANT
  return undefined
}

const commentLineDeco = Decoration.line({ class: 'hl-comment' })
const errorLineDeco = Decoration.line({ class: 'hl-error' })
const ipMarkDeco = Decoration.mark({ class: 'hl-ip' })
const commentMarkDeco = Decoration.mark({ class: 'hl-comment' })

function buildDecorations(view: EditorView): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>()
  const doc = view.state.doc

  for (const { from, to } of view.visibleRanges) {
    let pos = from
    while (pos <= to) {
      const line = doc.lineAt(pos)
      const text = line.text

      if (text.length > 0) {
        if (isHostsCommentLine(text)) {
          builder.add(line.from, line.from, commentLineDeco)
        } else {
          // 行尾注释：从 # 到行末单独着色，记录本身仍按 IP / 错误处理。
          const commentStart = text.indexOf('#')
          if (!isValidHostsLine(text)) {
            builder.add(line.from, line.from, errorLineDeco)
          } else {
            const m = text.match(IP_RE)
            if (m) {
              const ipStart = line.from + m[1].length
              const ipEnd = ipStart + m[2].length
              builder.add(ipStart, ipEnd, ipMarkDeco)
            }
          }
          if (commentStart >= 0) {
            builder.add(line.from + commentStart, line.to, commentMarkDeco)
          }
        }
      }

      if (line.to >= to) break
      pos = line.to + 1
    }
  }

  return builder.finish()
}

export const hostsHighlighter = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet

    constructor(view: EditorView) {
      this.decorations = buildDecorations(view)
    }

    update(u: ViewUpdate) {
      if (u.docChanged || u.viewportChanged) {
        this.decorations = buildDecorations(u.view)
      }
    }
  },
  { decorations: (v) => v.decorations },
)

// Theme intentionally does NOT touch .cm-scroller — its baseTheme `fontFamily: monospace`
// is fine as a fallback, and the project's editor font is applied via the SCSS module
// (with selector specificity raised above baseTheme's `.cm-scroller`).
const hostsTheme = EditorView.theme({
  '&': {
    height: '100%',
    backgroundColor: 'var(--swh-editor-bg-color)',
    color: 'var(--swh-editor-text-color)',
    fontSize: 'var(--swh-editor-font-size)',
    lineHeight: 'var(--swh-editor-line-height)',
  },
  '.cm-content': {
    padding: '8px 0',
    caretColor: 'transparent',
  },
  '&.cm-focused .cm-content': {
    caretColor: 'var(--swh-editor-text-color)',
  },
  '.cm-gutters': {
    backgroundColor: 'var(--swh-editor-gutter-bg)',
    color: 'var(--swh-editor-line-number-color)',
    border: 'none',
  },
  '.cm-lineNumbers .cm-gutterElement': {
    padding: '0 6px 0 8px',
    cursor: 'pointer',
    fontSize: '12px',
    userSelect: 'none',
  },
  // drawSelection 绘制的选区背景：用主题选中色并降低不透明度，
  // 保证深浅色下文字都可读。
  '.cm-selectionBackground, &.cm-focused .cm-selectionBackground': {
    backgroundColor: 'var(--swh-tree-selected-bg)',
    opacity: '0.35',
  },
  // 内置搜索面板（Ctrl+F）：浮动卡片，配色/圆角/阴影沿用应用风格。
  // 面板基于文档内容搜索，不依赖 CodeMirror 的视口虚拟化，
  // 因此不会出现 WebView2 原生查找「滚到哪才搜到哪」的问题。
  // 注意：CodeMirror 会给 .cm-panels 写内联 top: 0（面板贴齐编辑器顶部），
  // 页面查找条（DomFindBar）按同样的位置对齐。
  '.cm-panels': {
    position: 'absolute',
    right: '10px',
    left: 'auto',
    width: '660px',
    maxWidth: 'calc(100% - 24px)',
    zIndex: '40',
    backgroundColor: 'transparent',
    color: 'var(--swh-editor-text-color)',
  },
  '.cm-panels-top': {
    borderBottom: 'none',
  },
  '.cm-panel.cm-search': {
    position: 'relative',
    boxSizing: 'border-box',
    display: 'flex',
    flexWrap: 'wrap',
    alignItems: 'center',
    gap: '5px',
    width: '100%',
    minHeight: '44px',
    padding: '8px 34px 8px 10px',
    backgroundColor: 'var(--swh-editor-bg-color)',
    color: 'var(--swh-editor-text-color)',
    border: '1px solid var(--swh-border-color-0)',
    borderRadius: '8px',
    boxShadow: '0 10px 28px rgba(0, 0, 0, 0.18)',
    // 面板在 .cm-editor 内，默认继承等宽字体，中文会回退得很难看；
    // 改用应用 UI 的无衬线字体。行高固定 18px，与页面查找条一致。
    fontFamily:
      'var(--mantine-font-family, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif)',
    fontSize: '12px',
    lineHeight: '18px',
  },
  // 面板用 flex 自动换行，隐藏 CodeMirror 自带的 <br> 分隔。
  '.cm-panel.cm-search br': {
    display: 'none',
  },
  // 输入框 + 内嵌在右端的「当前/总数」（searchCount.ts 注入）。
  '.cm-search-input-wrap': {
    position: 'relative',
    display: 'flex',
    // 固定宽度与高度，和页面查找条完全一致。
    flex: '1 1 180px',
    minWidth: '120px',
    height: '26px',
  },
  '.cm-panel.cm-search input.cm-textfield': {
    flex: 'none',
    width: '100%',
    height: '26px',
    margin: '0',
    padding: '0 58px 0 8px',
    backgroundColor: 'var(--swh-editor-bg-color)',
    color: 'var(--swh-editor-text-color)',
    border: '1px solid var(--swh-border-color-0)',
    borderRadius: '6px',
    outline: 'none',
    fontFamily: 'inherit',
    fontSize: 'inherit',
  },
  '.cm-panel.cm-search input.cm-textfield:focus': {
    borderColor: 'var(--swh-primary-color)',
  },
  // 搜索面板的「当前/总数」（由 searchCount.ts 插入）。
  '.cm-search-count': {
    position: 'absolute',
    right: '8px',
    top: '50%',
    transform: 'translateY(-50%)',
    pointerEvents: 'none',
    minWidth: '40px',
    textAlign: 'right',
    fontSize: '12px',
    color: 'var(--swh-font-color-weak)',
    fontVariantNumeric: 'tabular-nums',
    whiteSpace: 'nowrap',
  },
  // 搜索历史下拉（findHistory.ts 注入）。
  '.cm-search-history': {
    position: 'absolute',
    top: 'calc(100% + 6px)',
    left: '0',
    right: '0',
    zIndex: '20',
    maxHeight: '200px',
    overflowY: 'auto',
    overflowX: 'hidden',
    padding: '4px',
    backgroundColor: 'var(--swh-editor-bg-color)',
    border: '1px solid var(--swh-border-color-0)',
    borderRadius: '8px',
    boxShadow: '0 8px 24px rgba(0, 0, 0, 0.16)',
  },
  '.cm-search-history-row': {
    display: 'flex',
    alignItems: 'center',
    borderRadius: '6px',
  },
  '.cm-search-history-row:hover': {
    backgroundColor: 'var(--swh-border-color-0)',
  },
  '.cm-search-history-item': {
    flex: '1 1 auto',
    minWidth: '0',
    boxSizing: 'border-box',
    padding: '5px 8px',
    overflow: 'hidden',
    backgroundColor: 'transparent',
    color: 'var(--swh-editor-text-color)',
    border: 'none',
    borderRadius: '6px',
    cursor: 'pointer',
    fontFamily: 'inherit',
    fontSize: '12px',
    lineHeight: '1.5',
    textAlign: 'left',
    textOverflow: 'ellipsis',
    whiteSpace: 'nowrap',
  },
  '.cm-search-history-item:hover': {
    color: 'var(--swh-primary-color)',
  },
  '.cm-search-history-delete': {
    flexShrink: '0',
    width: '20px',
    height: '20px',
    marginRight: '2px',
    padding: '0',
    backgroundColor: 'transparent',
    color: 'var(--swh-font-color-weak)',
    border: 'none',
    borderRadius: '4px',
    cursor: 'pointer',
    fontFamily: 'inherit',
    fontSize: '13px',
    lineHeight: '20px',
  },
  '.cm-search-history-delete:hover': {
    color: 'var(--swh-editor-text-color)',
    backgroundColor: 'var(--swh-border-color-0)',
  },
  '.cm-panel.cm-search button.cm-button': {
    flexShrink: '0',
    height: '26px',
    padding: '0 10px',
    backgroundColor: 'transparent',
    backgroundImage: 'none',
    color: 'var(--swh-editor-text-color)',
    border: '1px solid var(--swh-border-color-0)',
    borderRadius: '6px',
    cursor: 'pointer',
    fontFamily: 'inherit',
    fontSize: 'inherit',
    whiteSpace: 'nowrap',
  },
  '.cm-panel.cm-search button.cm-button:hover': {
    color: 'var(--swh-primary-color)',
    borderColor: 'var(--swh-primary-color)',
  },
  '.cm-panel.cm-search label': {
    display: 'inline-flex',
    flexShrink: '0',
    alignItems: 'center',
    gap: '4px',
    color: 'var(--swh-font-color-weak)',
    fontSize: '12px',
    whiteSpace: 'nowrap',
  },
  '.cm-panel.cm-search label input': {
    accentColor: 'var(--swh-primary-color)',
  },
  '.cm-panel.cm-search [name=close]': {
    position: 'absolute',
    top: '4px',
    right: '6px',
    width: '24px',
    height: '24px',
    padding: '0',
    fontFamily: 'inherit',
    fontSize: '16px',
    lineHeight: '22px',
    color: 'var(--swh-font-color-weak)',
    backgroundColor: 'transparent',
    border: 'none',
    borderRadius: '6px',
    cursor: 'pointer',
  },
  '.cm-panel.cm-search [name=close]:hover': {
    color: 'var(--swh-editor-text-color)',
    backgroundColor: 'var(--swh-border-color-0)',
  },
  // 搜索命中高亮：与编辑器选区色区分开。
  '.cm-searchMatch': {
    backgroundColor: 'rgba(255, 196, 0, 0.35)',
    outline: '1px solid rgba(255, 196, 0, 0.6)',
  },
  '.cm-searchMatch.cm-searchMatch-selected': {
    backgroundColor: 'rgba(255, 140, 0, 0.55)',
  },
})

export interface BuildExtensionsOptions {
  initialReadOnly: boolean
  onDocChange: (next: string) => void
  onGutterClick: (lineIndex: number) => void
  /** 打开注释里的链接（Ctrl/Cmd + 点击）。 */
  onOpenUrl: (url: string) => void
  /** 光标所在行变化（1 起），供 Markdown 大纲高亮使用。 */
  onSelectionChange?: (line: number) => void
  /** macOS 用 Cmd，其它平台用 Ctrl。 */
  isMac?: boolean
  /** Markdown 源码模式：启用 Markdown 语法高亮，关闭 hosts 专用高亮与行号点击注释。 */
  markdown?: boolean
  /** 界面语言：搜索面板等 CodeMirror 内置文案跟随界面语言。 */
  locale?: string
}

export interface BuiltExtensions {
  extensions: Extension[]
  readOnlyCompartment: Compartment
  /** 语言切换时用它 reconfigure 搜索面板文案，无需重建编辑器。 */
  phrasesCompartment: Compartment
}

export function buildExtensions({
  initialReadOnly,
  onDocChange,
  onGutterClick,
  onOpenUrl,
  onSelectionChange,
  isMac = false,
  markdown: isMarkdown = false,
  locale,
}: BuildExtensionsOptions): BuiltExtensions {
  const readOnlyCompartment = new Compartment()
  const phrasesCompartment = new Compartment()
  const phrases = searchPhrasesForLocale(locale)

  const gutter = isMarkdown
    ? lineNumbers()
    : lineNumbers({
        domEventHandlers: {
          mousedown(view, line, event) {
            // CM 6 Line.number is 1-based; our toggleCommentByLine wants 0-based.
            const lineIdx = view.state.doc.lineAt(line.from).number - 1
            onGutterClick(lineIdx)
            ;(event as MouseEvent).preventDefault()
            return true
          },
        },
      })

  const extensions: Extension[] = [
    history(),
    // 多选区是列选择的前提：不开启时 dispatch 会把多 range 折叠成一个。
    EditorState.allowMultipleSelections.of(true),
    gutter,
    // 搜索键位放在前面：Mod-f 打开 CodeMirror 面板（基于文档而非 DOM），
    // 避免 WebView2 原生查找只搜到已渲染行的问题。
    keymap.of([...searchKeymap, ...defaultKeymap, ...historyKeymap]),
    search({ top: true }),
    // Alt + 拖动 = 矩形（列）选择，多行同列可一次编辑；平时不改变行为。
    // drawSelection 负责绘制选区：多选区（列选择）只能由它渲染。
    rectangularSelection(),
    crosshairCursor(),
    drawSelection(),
    // md 源码用 Markdown 语法高亮；hosts 专用的注释/IP/错误高亮只在
    // 普通 hosts 条目启用（否则 Markdown 文本会被全量标红）。
    isMarkdown ? markdown() : hostsHighlighter,
    // 注释内链接只在 hosts 条目启用（Markdown 的链接由预览渲染处理）。
    ...(isMarkdown ? [] : [commentLinks(isMac, onOpenUrl)]),
    hostsTheme,
    EditorView.updateListener.of((u) => {
      if (u.docChanged) onDocChange(u.state.doc.toString())
      if (onSelectionChange && (u.selectionSet || u.docChanged)) {
        onSelectionChange(u.state.doc.lineAt(u.state.selection.main.head).number)
      }
    }),
    readOnlyCompartment.of(readOnlyExtensions(initialReadOnly)),
    phrasesCompartment.of(phrases ? EditorState.phrases.of(phrases) : []),
  ]

  return { extensions, readOnlyCompartment, phrasesCompartment }
}

export function readOnlyExtensions(readOnly: boolean): Extension {
  return [EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)]
}
