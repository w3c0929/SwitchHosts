import type { EditorView } from '@codemirror/view'

// 所有已挂载的内容编辑器（hosts 编辑器、历史查看器等）按挂载顺序入栈。
// Ctrl+F 时从后往前找第一个「真实可见」的编辑器；都不存在时，
// 页面退回到 DOM 查找（Markdown 预览、列表等）。
const views: EditorView[] = []

/** 注册一个可供 Ctrl+F 搜索的编辑器，返回注销函数。 */
export function registerFindView(view: EditorView): () => void {
  views.push(view)
  return () => {
    const index = views.indexOf(view)
    if (index >= 0) views.splice(index, 1)
  }
}

/** 返回最近注册且可见的编辑器；没有则返回 null。 */
export function getActiveFindView(): EditorView | null {
  for (let i = views.length - 1; i >= 0; i--) {
    const view = views[i]
    if (view.dom.isConnected && view.dom.offsetParent) return view
  }
  return null
}

/** 返回全部已注册编辑器（用于关闭可能残留在隐藏编辑器里的搜索面板）。 */
export function getAllFindViews(): EditorView[] {
  return views.slice()
}
