import React, { useEffect, useRef, useState } from 'react'
import useI18n from '@renderer/models/useI18n'
import { searchPhrasesForLocale } from '@renderer/components/Editor/hosts_cm'
import { buildMatcher, type FindOptions } from '@renderer/utils/findMatcher'
import { getFindSession, setFindSession } from '@renderer/utils/findSession'
import { loadFindHistory, pushFindHistory, removeFindHistory } from '@renderer/utils/searchHistory'
import styles from './index.module.scss'

interface Props {
  open: boolean
  onClose: () => void
  /** 当前条目标识：切换文件时保持查找条打开，并重算新页面内容。 */
  revision?: string
}

export type DomFindOptions = FindOptions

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

const DomFindBar = ({ open, onClose, revision }: Props) => {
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
  const [history, setHistory] = useState<string[]>(() => loadFindHistory())
  const [historyOpen, setHistoryOpen] = useState(false)
  // 点击输入框时展示全部历史（即使与当前输入相同）；输入过程中过滤掉重复项。
  const [historyShowAll, setHistoryShowAll] = useState(false)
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
    // 切换条目（revision 变化）时，等新内容渲染完成再重算。
    const timer = window.setTimeout(
      () => {
        setRanges(collectDomMatchRanges(debouncedQuery, { caseSensitive, regexp, wholeWord }))
        setCurrentIndex(0)
      },
      revision ? 150 : 0,
    )
    return () => window.clearTimeout(timer)
  }, [debouncedQuery, caseSensitive, regexp, wholeWord, open, revision])

  // 页面内容变化（切换文件、预览重渲染）时自动重算，保持查找结果同步。
  useEffect(() => {
    if (!open) return

    let timer = 0
    const schedule = () => {
      window.clearTimeout(timer)
      timer = window.setTimeout(() => {
        setRanges(collectDomMatchRanges(debouncedQuery, { caseSensitive, regexp, wholeWord }))
        setCurrentIndex(0)
      }, 200)
    }

    const observer = new MutationObserver((mutations) => {
      // 忽略查找条自身的变化（计数文字、输入框更新等）。
      const onlyOwn = mutations.every((mutation) => {
        const target =
          mutation.target instanceof Element ? mutation.target : mutation.target.parentElement
        return !!target?.closest('[data-swh-find-ignore]')
      })
      if (!onlyOwn) schedule()
    })

    observer.observe(document.body, { childList: true, subtree: true, characterData: true })
    return () => {
      observer.disconnect()
      window.clearTimeout(timer)
    }
  }, [open, debouncedQuery, caseSensitive, regexp, wholeWord])

  // 打开时恢复上一次的查找会话（从编辑器面板迁移过来时同样生效），
  // 并重新读取历史（与编辑器面板共享同一份记录）。
  useEffect(() => {
    if (!open) return
    const timer = window.setTimeout(() => {
      const latest = loadFindHistory()
      const session = getFindSession()
      setHistory(latest)
      setHistoryOpen(latest.length > 0)
      setHistoryShowAll(false)
      setQuery(session.query)
      setCaseSensitive(session.caseSensitive)
      setRegexp(session.regexp)
      setWholeWord(session.wholeWord)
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
  // 输入过程中排除与输入相同的项；点击输入框时展示全部历史。
  const visibleHistory = history.filter((item) => item !== query)
  const historyItems = historyShowAll ? history : visibleHistory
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
  const close = () => {
    setHistory(pushFindHistory(query))
    setHistoryOpen(false)
    onClose()
  }

  return (
    <div className={styles.bar} data-swh-find-ignore data-testid="dom-find-bar">
      <div className={styles.inputWrap}>
        <input
          ref={inputRef}
          className={styles.input}
          value={query}
          placeholder={t('Find')}
          aria-label={t('Find')}
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => {
            setQuery(e.currentTarget.value)
            setFindSession({ query: e.currentTarget.value })
            setHistoryShowAll(false)
          }}
          onFocus={() => setHistoryOpen(history.length > 0)}
          onClick={() => {
            // 点击输入框：展示全部历史（含与当前输入相同的项）。
            setHistoryOpen(history.length > 0)
            setHistoryShowAll(true)
          }}
          onBlur={() => {
            // 输入后直接点别处（未按 Enter）也记入历史。
            if (query) setHistory(pushFindHistory(query))
            setHistoryOpen(false)
          }}
          onKeyDown={(e) => {
            // 输入法确认候选词的 Enter/Escape 不触发查找操作。
            if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return

            if (e.key === 'Enter') {
              e.preventDefault()
              setHistory(pushFindHistory(query))
              setHistoryOpen(false)
              if (e.shiftKey) goPrev()
              else goNext()
            } else if (e.key === 'Escape') {
              e.preventDefault()
              close()
            }
          }}
        />
        <span className={styles.count}>{total > 0 ? `${currentIndex + 1}/${total}` : '0/0'}</span>
        {historyOpen && historyItems.length > 0 ? (
          <div className={styles.history} data-swh-find-ignore>
            {historyItems.map((item) => (
              <div key={item} className={styles.historyRow}>
                <button
                  type="button"
                  className={styles.historyItem}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => {
                    setQuery(item)
                    setFindSession({ query: item })
                    setHistoryOpen(false)
                    inputRef.current?.focus()
                  }}
                >
                  {item}
                </button>
                <button
                  type="button"
                  className={styles.historyDelete}
                  aria-label={`${t('close')} ${item}`}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => setHistory(removeFindHistory(item))}
                >
                  ×
                </button>
              </div>
            ))}
          </div>
        ) : null}
      </div>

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
          onChange={(e) => {
            setCaseSensitive(e.currentTarget.checked)
            setFindSession({ caseSensitive: e.currentTarget.checked })
          }}
        />
        {t('match case')}
      </label>
      <label className={styles.label}>
        <input
          type="checkbox"
          checked={regexp}
          onChange={(e) => {
            setRegexp(e.currentTarget.checked)
            setFindSession({ regexp: e.currentTarget.checked })
          }}
        />
        {t('regexp')}
      </label>
      <label className={styles.label}>
        <input
          type="checkbox"
          checked={wholeWord}
          onChange={(e) => {
            setWholeWord(e.currentTarget.checked)
            setFindSession({ wholeWord: e.currentTarget.checked })
          }}
        />
        {t('by word')}
      </label>

      <button className={styles.close} type="button" aria-label={t('close')} onClick={close}>
        ×
      </button>
    </div>
  )
}

export default DomFindBar
