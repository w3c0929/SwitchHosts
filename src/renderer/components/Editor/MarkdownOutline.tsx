import useI18n from '@renderer/models/useI18n'
import { ScrollArea, TextInput } from '@mantine/core'
import { IconFilter } from '@tabler/icons-react'
import clsx from 'clsx'
import React, { useEffect, useMemo, useState } from 'react'
import { buildOutlineRows, type MarkdownHeading, parseMarkdownHeadings } from './markdownHeadings'
import styles from './MarkdownOutline.module.scss'

interface Props {
  content: string
  width: number
  /** 当前视图：决定高亮跟随的是预览滚动还是编辑光标。 */
  mode: 'preview' | 'split' | 'source'
  previewRef: React.RefObject<HTMLDivElement | null>
  /** 编辑模式下的光标行号（1 起）。 */
  cursorLine: number
  onJump: (heading: MarkdownHeading) => void
  onResizeStart: (e: React.PointerEvent<HTMLDivElement>) => void
}

const HEADING_SELECTOR = 'h1,h2,h3,h4,h5,h6'

const MarkdownOutline = ({
  content,
  width,
  mode,
  previewRef,
  cursorLine,
  onJump,
  onResizeStart,
}: Props) => {
  const { lang } = useI18n()
  const [filter, setFilter] = useState('')
  const [scrollActiveIndex, setScrollActiveIndex] = useState(-1)
  const listRef = React.useRef<HTMLDivElement>(null)

  const headings = useMemo(() => parseMarkdownHeadings(content), [content])
  const rows = useMemo(() => buildOutlineRows(headings, filter), [headings, filter])
  const visibleRows = rows.filter((row) => row.visible)

  // 编辑模式：高亮由光标行直接推导，不需要 effect。
  const sourceActiveIndex = useMemo(() => {
    if (mode !== 'source') return -1
    let idx = -1
    headings.forEach((heading, i) => {
      if (heading.line <= cursorLine) idx = i
    })
    return idx
  }, [mode, headings, cursorLine])

  // 预览 / 预编：高亮跟随预览滚动位置。
  useEffect(() => {
    if (mode === 'source') return
    const root = previewRef.current
    if (!root) return
    const update = () => {
      const rootTop = root.getBoundingClientRect().top
      let idx = -1
      root.querySelectorAll(HEADING_SELECTOR).forEach((el, i) => {
        const offset = el.getBoundingClientRect().top - rootTop + root.scrollTop
        if (offset <= root.scrollTop + 24) idx = i
      })
      setScrollActiveIndex(idx)
    }
    // 首帧用 rAF 异步算一次，避免在 effect 内同步 setState。
    const raf = window.requestAnimationFrame(update)
    root.addEventListener('scroll', update, { passive: true })
    const observer =
      typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(() => update())
    observer?.observe(root)
    return () => {
      window.cancelAnimationFrame(raf)
      root.removeEventListener('scroll', update)
      observer?.disconnect()
    }
  }, [mode, previewRef, headings])

  const activeIndex = mode === 'source' ? sourceActiveIndex : scrollActiveIndex

  // 高亮项移出可视区时，把大纲自身滚动到能看见它的位置。
  useEffect(() => {
    const list = listRef.current
    if (!list || activeIndex < 0) return
    const active = list.querySelector<HTMLElement>('[data-active="true"]')
    active?.scrollIntoView({ block: 'nearest' })
  }, [activeIndex])

  return (
    <aside className={styles.root} style={{ width }} data-testid="md-outline">
      <div
        className={styles.resizer}
        role="separator"
        aria-label="Resize outline"
        data-testid="md-outline-resizer"
        onPointerDown={onResizeStart}
      />
      <div className={styles.header}>
        <TextInput
          size="xs"
          value={filter}
          onChange={(e) => setFilter(e.currentTarget.value)}
          placeholder={lang.md_outline_filter}
          aria-label={lang.md_outline_filter}
          leftSection={<IconFilter size={14} />}
          data-testid="md-outline-filter"
        />
      </div>
      <ScrollArea className={styles.list} scrollbars="y" type="hover">
        <div ref={listRef} className={styles.list_inner}>
          {visibleRows.length === 0 ? (
            <div className={styles.empty}>{lang.md_outline_empty}</div>
          ) : (
            visibleRows.map(({ heading, depth }) => (
              <button
                key={heading.index}
                type="button"
                data-active={heading.index === activeIndex}
                className={clsx(styles.item, heading.index === activeIndex && styles.active)}
                style={{ paddingLeft: 10 + depth * 14 }}
                title={heading.text}
                onClick={() => {
                  setScrollActiveIndex(heading.index)
                  onJump(heading)
                }}
              >
                {heading.text}
              </button>
            ))
          )}
        </div>
      </ScrollArea>
    </aside>
  )
}

export default MarkdownOutline
