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
import { isHostsCommentLine, isValidHostsLine } from './hosts_highlight'
import { commentLinks } from './hosts_links'

const IP_RE = /^(\s*)([\w.:%]+)/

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
}

export interface BuiltExtensions {
  extensions: Extension[]
  readOnlyCompartment: Compartment
}

export function buildExtensions({
  initialReadOnly,
  onDocChange,
  onGutterClick,
  onOpenUrl,
  onSelectionChange,
  isMac = false,
  markdown: isMarkdown = false,
}: BuildExtensionsOptions): BuiltExtensions {
  const readOnlyCompartment = new Compartment()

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
    keymap.of([...defaultKeymap, ...historyKeymap]),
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
  ]

  return { extensions, readOnlyCompartment }
}

export function readOnlyExtensions(readOnly: boolean): Extension {
  return [EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)]
}
