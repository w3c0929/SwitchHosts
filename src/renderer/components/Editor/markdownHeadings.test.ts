import { describe, expect, it } from 'vitest'
import { buildOutlineRows, parseMarkdownHeadings } from './markdownHeadings'

describe('parseMarkdownHeadings', () => {
  it('reads ATX headings with their level and line', () => {
    const md = ['# One', '', '## Two', '### Three'].join('\n')
    expect(parseMarkdownHeadings(md)).toEqual([
      { level: 1, text: 'One', line: 1, index: 0 },
      { level: 2, text: 'Two', line: 3, index: 1 },
      { level: 3, text: 'Three', line: 4, index: 2 },
    ])
  })

  it('reads setext headings', () => {
    const md = ['Title', '=====', '', 'Sub', '-----'].join('\n')
    expect(parseMarkdownHeadings(md)).toEqual([
      { level: 1, text: 'Title', line: 1, index: 0 },
      { level: 2, text: 'Sub', line: 4, index: 1 },
    ])
  })

  it('skips fenced code blocks', () => {
    const md = ['# Real', '```', '# not a heading', '```', '~~~', '# still not', '~~~', '## After'].join(
      '\n',
    )
    expect(parseMarkdownHeadings(md).map((h) => h.text)).toEqual(['Real', 'After'])
  })

  it('cleans inline markup in heading text', () => {
    const md = '# **Bold** and `code` and [link](https://x.test) and ![img](a.png)'
    expect(parseMarkdownHeadings(md)[0].text).toBe('Bold and code and link and img')
  })

  it('ignores list lines followed by a rule', () => {
    const md = ['- item', '---', ''].join('\n')
    expect(parseMarkdownHeadings(md)).toEqual([])
  })

  it('returns an empty list for empty content', () => {
    expect(parseMarkdownHeadings('')).toEqual([])
  })
})

describe('buildOutlineRows', () => {
  const headings = parseMarkdownHeadings(
    ['# A', '## A1', '## A2', '### A2a', '# B'].join('\n'),
  )

  it('indents nested headings by level', () => {
    expect(buildOutlineRows(headings, '').map((row) => row.depth)).toEqual([0, 1, 1, 2, 0])
  })

  it('keeps matches and their ancestors when filtering', () => {
    const rows = buildOutlineRows(headings, 'a2a')
    expect(rows.filter((row) => row.visible).map((row) => row.heading.text)).toEqual([
      'A',
      'A2',
      'A2a',
    ])
  })

  it('filters case-insensitively', () => {
    const rows = buildOutlineRows(headings, 'B')
    expect(rows.filter((row) => row.visible).map((row) => row.heading.text)).toEqual(['B'])
  })
})
