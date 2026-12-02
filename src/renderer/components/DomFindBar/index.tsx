import React, { useEffect, useRef, useState } from 'react'
import useI18n from '@renderer/models/useI18n'
import { searchPhrasesForLocale } from '@renderer/components/Editor/hosts_cm'
import styles from './index.module.scss'

interface Props {
  open: boolean
  onClose: () => void
}

export interface DomFindOptions {
  caseSensitive?: boolean
  regexp?: boolean
  wholeWord?: boolean
}

const HIGHLIGHT_ALL = 'swh-find-all'
const HIGHLIGHT_CURRENT = 'swh-find-current'

// 与编辑器搜索面板（CodeMirror phrases）保持同样的英文兜底文案。
const FALLBACK_PHRASES: Record<string, string> = {
  Find: 'Find',
  next: 'next',
  previous: 'previous',
  all: 'all',
  'match case': 'match case',
  regexp: 'regexp',
  'by word': 'by word',
  close: 'close',
}

type HighlightCtor = new (...ranges: Range[]) => object
interface HighlightRegistry {
  set: (name: string, highlight: object) => void
  delete: (name: string) => void
}

/// CSS Custom Highlight API（Chromium 105+，WebView2 支持）。
function getHighlightSupport(): { registry: HighlightRegistry; ctor: HighlightCtor } | null {
  const registry = (CSS as unknown as { highlights?: HighlightRegistry }).highlights
  const ctor = (window as unknown as { Highlight?: HighlightCtor }).Highlight
  return registry && ctor ? { registry, ctor } : null
}

function isTextVisible(parent: HTMLElement): boolean {
  if (!parent.getClientRects().length) return false
  const style = window.getComputedStyle(parent)
  return style.display !== 'none' && style.visibility !== 'hidden'
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

function buildMatcher(query: string, options: DomFindOptions): RegExp | null {
  if (!query) return null

  let pattern = options.regexp ? query : escapeRegExp(query)
  if (options.wholeWord) pattern = `\\b(?:${pattern})\\b`

  try {
    return new RegExp(pattern, options.caseSensitive ? 'g' : 'gi')
  } catch {
    return null
  }
}

/// 在可见页面文本中查找所有匹配范围。
/// 跳过查找条自身、脚本/样式，以及 CodeMirror 编辑区（编辑器有专属面板）。
export function collectDomMatchRanges(
  query: string,
  options: DomFindOptions = {},
): Range[] {
  const matcher = buildMatcher(query, options)
  if (!matcher) return []

  const ranges: Range[] = []
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, {
    acceptNode(node: Node) {
      const parent = node.parentElement
      if (!parent) return NodeFilter.FILTER_REJECT
      if (parent.closest('[data-swh-find-ignore]')) return NodeFilter.FILTER_REJECT
      if (parent.closest('script, style, noscript')) return NodeFilter.FILTER_REJECT
      // 编辑器内容由 CodeMirror 自己搜索（虚拟滚动下 DOM 不完整）。
      if (parent.closest('.cm-editor')) return NodeFilter.FILTER_REJECT
      if (!isTextVisible(parent)) return NodeFilter.FILTER_REJECT
      return NodeFilter.FILTER_ACCEPT
    },
  })

  let node = walker.nextNode()
  while (node) {
    const text = node.textContent ?? ''
    matcher.lastIndex = 0
    let match = matcher.exec(text)
    while (match) {
      if (match[0].length > 0) {
        const range = document.createRange()
        range.setStart(node, match.index)
        range.setEnd(node, match.index + match[0].length)
        ranges.push(range)
      } else {
        // 零宽匹配（如 ^ 或 (?:)）会卡住 exec，直接跳过。
        matcher.lastIndex += 1
      }
      match = matcher.exec(text)
    }
    node = walker.nextNode()
  }

  return ranges
}

const DomFindBar = ({ open, onClose }: Props) => {
  const { locale } = useI18n()
  const phrases = searchPhrasesForLocale(locale)
  const t = (key: string) => phrases?.[key] ?? FALLBACK_PHRASES[key] ?? key

  const [query, setQuery] = useState('')
  const [debouncedQuery, setDebouncedQuery] = useState('')
  const [caseSensitive, setCaseSensitive] = useState(false)
  const [regexp, setRegexp] = useState(false)
  const [wholeWord, setWholeWord] = useState(false)
  const [ranges, setRanges] = useState<Range[]>([])
  const [currentIndex, setCurrentIndex] = useState(0)
  const inputRef = useRef<HTMLInputElement>(null)

  // 输入防抖：预览页的大文档也不至于每个按键全量扫描。
  useEffect(() => {
    if (!open) return
    const timer = window.setTimeout(() => setDebouncedQuery(query), 120)
    return () => window.clearTimeout(timer)
  }, [query, open])

  useEffect(() => {
    if (!open) {
      // eslint-disable-next-line react-hooks/set-state-in-effect -- DOM 查询结果必须写入本地状态，供高亮与跳转使用
      setRanges([])
      return
    }
    setRanges(collectDomMatchRanges(debouncedQuery, { caseSensitive, regexp, wholeWord }))
    setCurrentIndex(0)
  }, [debouncedQuery, caseSensitive, regexp, wholeWord, open])

  // 打开时聚焦并选中已有内容，便于直接替换关键词。
  useEffect(() => {
    if (!open) return
    const timer = window.setTimeout(() => {
      inputRef.current?.focus()
      inputRef.current?.select()
    }, 0)
    return () => window.clearTimeout(timer)
  }, [open])

  // 应用/清除高亮。
  useEffect(() => {
    const support = getHighlightSupport()
    if (!support || !open) return

    const { registry, ctor } = support
    if (ranges.length === 0) {
      registry.delete(HIGHLIGHT_ALL)
      registry.delete(HIGHLIGHT_CURRENT)
      return
    }

    registry.set(HIGHLIGHT_ALL, new ctor(...ranges))
    const current = ranges[currentIndex]
    if (current) registry.set(HIGHLIGHT_CURRENT, new ctor(current))
    else registry.delete(HIGHLIGHT_CURRENT)
  }, [ranges, currentIndex, open])

  // 关闭/卸载时清掉高亮。
  useEffect(() => {
    const support = getHighlightSupport()
    return () => {
      support?.registry.delete(HIGHLIGHT_ALL)
      support?.registry.delete(HIGHLIGHT_CURRENT)
    }
  }, [])

  // 当前匹配滚动到视野中央。
  useEffect(() => {
    if (!open) return
    const range = ranges[currentIndex]
    if (!range) return
    const el = range.startContainer.parentElement
    el?.scrollIntoView({ block: 'center' })
  }, [ranges, currentIndex, open])

  if (!open) return null

  const total = ranges.length
  const goNext = () => {
    if (total === 0) return
    setCurrentIndex((index) => (index + 1) % total)
  }
  const goPrev = () => {
    if (total === 0) return
    setCurrentIndex((index) => (index - 1 + total) % total)
  }
  const goFirst = () => {
    if (total > 0) setCurrentIndex(0)
  }

  return (
    <div className={styles.bar} data-swh-find-ignore data-testid="dom-find-bar">
      <input
        ref={inputRef}
        className={styles.input}
        value={query}
        placeholder={t('Find')}
        aria-label={t('Find')}
        onChange={(e) => setQuery(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter') {
            e.preventDefault()
            if (e.shiftKey) goPrev()
            else goNext()
          } else if (e.key === 'Escape') {
            e.preventDefault()
            onClose()
          }
        }}
      />

      <button className={styles.button} type="button" onClick={goNext}>
        {t('next')}
      </button>
      <button className={styles.button} type="button" onClick={goPrev}>
        {t('previous')}
      </button>
      <button className={styles.button} type="button" onClick={goFirst}>
        {t('all')}
      </button>

      <label className={styles.label}>
        <input
          type="checkbox"
          checked={caseSensitive}
          onChange={(e) => setCaseSensitive(e.currentTarget.checked)}
        />
        {t('match case')}
      </label>
      <label className={styles.label}>
        <input
          type="checkbox"
          checked={regexp}
          onChange={(e) => setRegexp(e.currentTarget.checked)}
        />
        {t('regexp')}
      </label>
      <label className={styles.label}>
        <input
          type="checkbox"
          checked={wholeWord}
          onChange={(e) => setWholeWord(e.currentTarget.checked)}
        />
        {t('by word')}
      </label>

      <button className={styles.close} type="button" aria-label={t('close')} onClick={onClose}>
        ×
      </button>
    </div>
  )
}

export default DomFindBar
