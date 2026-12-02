export interface FindOptions {
  caseSensitive?: boolean
  regexp?: boolean
  wholeWord?: boolean
}

export function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

/// 构造查找用的全局正则；正则非法时返回 null（面板计数显示 0）。
export function buildMatcher(query: string, options: FindOptions = {}): RegExp | null {
  if (!query) return null

  let pattern = options.regexp ? query : escapeRegExp(query)
  if (options.wholeWord) pattern = `\\b(?:${pattern})\\b`

  try {
    return new RegExp(pattern, options.caseSensitive ? 'g' : 'gi')
  } catch {
    return null
  }
}
