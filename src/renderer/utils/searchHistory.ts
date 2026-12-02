const STORAGE_KEY = 'swh-find-history'
const MAX_ITEMS = 10

/// 读取最近搜索过的关键词（最近的在前）。
export function loadFindHistory(): string[] {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return []
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    return parsed.filter((item): item is string => typeof item === 'string' && item.length > 0)
  } catch {
    return []
  }
}

/// 记录一个搜索词（去重、最近的在前），返回更新后的列表。
export function pushFindHistory(query: string): string[] {
  const trimmed = query.trim()
  if (!trimmed) return loadFindHistory()

  const next = [trimmed, ...loadFindHistory().filter((item) => item !== trimmed)].slice(0, MAX_ITEMS)
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next))
  } catch {
    // localStorage 不可用时静默忽略：历史只是便利功能。
  }
  return next
}

/// 删除一条历史记录，返回更新后的列表。
export function removeFindHistory(query: string): string[] {
  const next = loadFindHistory().filter((item) => item !== query)
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next))
  } catch {
    // 同上：忽略存储失败。
  }
  return next
}
