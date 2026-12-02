export interface FindSession {
  query: string
  caseSensitive: boolean
  regexp: boolean
  wholeWord: boolean
}

// 编辑器搜索面板与页面查找条共享的「当前查找会话」。
// 切换视图/文件时用它把查询词迁移到另一个查找组件。
let session: FindSession = {
  query: '',
  caseSensitive: false,
  regexp: false,
  wholeWord: false,
}

export function getFindSession(): FindSession {
  return session
}

export function setFindSession(patch: Partial<FindSession>): void {
  session = { ...session, ...patch }
}
