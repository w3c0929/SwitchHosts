/**
 * Markdown 标题解析（用于目录树）。
 *
 * 规则：
 * - ATX 标题：`## 标题`
 * - Setext 标题：正文行 + `===` / `---`
 * - 跳过围栏代码块（``` / ~~~）里的内容
 * - 清理行内标记：粗体、斜体、行内代码、链接、图片、删除线、HTML 标签
 *
 * `index` 是标题在文档中的序号（0 起），用于和预览区渲染出的
 * h1..h6 顺序一一对应，跳转时不需要额外生成 id。
 */
export interface MarkdownHeading {
  level: number
  text: string
  /** 源码行号（1 起）。 */
  line: number
  /** 标题序号（0 起）。 */
  index: number
}

const ATX_RE = /^(#{1,6})\s+(.*?)\s*#*\s*$/
const SETEXT_H1_RE = /^\s*=+\s*$/
const SETEXT_H2_RE = /^\s*-+\s*$/
const FENCE_RE = /^\s*(`{3,}|~{3,})/
const LIST_OR_QUOTE_RE = /^\s*([-*+>]|\d+\.)\s/

function cleanInline(text: string): string {
  return text
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/`([^`]*)`/g, '$1')
    .replace(/<[^>]+>/g, '')
    .replace(/(~~)(.*?)\1/g, '$2')
    .replace(/(\*\*|__)(.*?)\1/g, '$2')
    .replace(/(\*|_)(.*?)\1/g, '$2')
    .replace(/\\([\\`*_{}[\]()#+\-.!])/g, '$1')
    .trim()
}

export function parseMarkdownHeadings(content: string): MarkdownHeading[] {
  if (!content) return []

  const lines = content.split('\n')
  const headings: MarkdownHeading[] = []
  let fence: string | null = null

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]

    const fenceMatch = line.match(FENCE_RE)
    if (fence) {
      // 只有同种字符、长度不短于开启围栏的才关闭。
      if (fenceMatch && fenceMatch[1][0] === fence[0] && fenceMatch[1].length >= fence.length) {
        fence = null
      }
      continue
    }
    if (fenceMatch) {
      fence = fenceMatch[1]
      continue
    }

    const atx = line.match(ATX_RE)
    if (atx) {
      const text = cleanInline(atx[2])
      if (text) {
        headings.push({ level: atx[1].length, text, line: i + 1, index: headings.length })
      }
      continue
    }

    // Setext：当前行有文本，下一行是 === 或 ---。
    if (line.trim() && !LIST_OR_QUOTE_RE.test(line) && i + 1 < lines.length) {
      const next = lines[i + 1]
      const isH1 = SETEXT_H1_RE.test(next)
      const isH2 = SETEXT_H2_RE.test(next)
      if (isH1 || isH2) {
        const text = cleanInline(line)
        if (text) {
          headings.push({
            level: isH1 ? 1 : 2,
            text,
            line: i + 1,
            index: headings.length,
          })
        }
        i += 1
      }
    }
  }

  return headings
}

export interface OutlineRow {
  heading: MarkdownHeading
  /** 相对最外层标题的缩进层级（0 起）。 */
  depth: number
  /** 过滤后是否可见（命中项及其祖先）。 */
  visible: boolean
}

/**
 * 生成渲染行：计算缩进，并按过滤词标记可见性。
 * 过滤时保留命中项及其祖先，其余隐藏。
 */
export function buildOutlineRows(headings: MarkdownHeading[], filter: string): OutlineRow[] {
  if (headings.length === 0) return []

  const minLevel = headings.reduce((min, h) => Math.min(min, h.level), 6)
  const query = filter.trim().toLowerCase()
  const visible = headings.map((h) => !query || h.text.toLowerCase().includes(query))

  if (query) {
    // 命中项的祖先也保留，保证层级上下文可见。
    const stack: number[] = []
    headings.forEach((heading, i) => {
      while (stack.length && headings[stack[stack.length - 1]].level >= heading.level) {
        stack.pop()
      }
      if (visible[i]) {
        for (const ancestor of stack) visible[ancestor] = true
      }
      stack.push(i)
    })
  }

  return headings.map((heading, i) => ({
    heading,
    depth: heading.level - minLevel,
    visible: visible[i],
  }))
}
