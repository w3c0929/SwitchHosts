import { StateEffect } from '@codemirror/state'
import { EditorView } from '@codemirror/view'
import { buildMatcher, type FindOptions } from '@renderer/utils/findMatcher'

interface PanelBinding {
  panel: HTMLElement
  wrapper: HTMLElement
  input: HTMLInputElement
  toggles: HTMLInputElement[]
  countEl: HTMLElement
  timer: number
}

function readOptions(panel: HTMLElement): FindOptions {
  const checked = (name: string) =>
    (panel.querySelector(`input[name=${name}]`) as HTMLInputElement | null)?.checked ?? false

  return {
    caseSensitive: checked('case'),
    regexp: checked('re'),
    wholeWord: checked('word'),
  }
}

/// 在 CodeMirror 搜索面板里显示「当前 / 总数」。
///
/// 面板 DOM 由 CodeMirror 动态创建，这里用 MutationObserver 绑定，
/// 文档/选区变化通过动态追加的 updateListener 刷新当前序号。
export function attachSearchCount(view: EditorView): () => void {
  let binding: PanelBinding | null = null
  let disposed = false

  const update = () => {
    if (!binding) return

    const { input, panel, countEl } = binding
    const query = input.value
    if (!query) {
      // 与页面查找条一致：空查询也显示 0/0，而不是留空。
      countEl.textContent = '0/0'
      return
    }

    const matcher = buildMatcher(query, readOptions(panel))
    if (!matcher) {
      countEl.textContent = '0/0'
      return
    }

    const text = view.state.doc.toString()
    const selection = view.state.selection.main
    let total = 0
    let current = 0

    let match = matcher.exec(text)
    while (match) {
      if (match[0].length > 0) {
        total += 1
        // 当前匹配 = 与编辑器选区重叠的那一个（按下 Enter 后选区落在匹配上）。
        if (
          current === 0 &&
          match.index <= selection.from &&
          selection.to <= match.index + match[0].length
        ) {
          current = total
        }
      } else {
        matcher.lastIndex += 1
      }
      match = matcher.exec(text)
    }

    countEl.textContent = total > 0 ? `${current || 1}/${total}` : '0/0'
  }

  const schedule = () => {
    if (!binding) return
    window.clearTimeout(binding.timer)
    binding.timer = window.setTimeout(update, 100)
  }

  const onInput = () => schedule()
  const onToggle = () => schedule()

  const unbind = () => {
    if (!binding) return
    window.clearTimeout(binding.timer)
    binding.input.removeEventListener('input', onInput)
    binding.toggles.forEach((toggle) => toggle.removeEventListener('change', onToggle))

    // 把输入框放回面板原位，再移除包装层。
    const { panel, wrapper, input } = binding
    if (wrapper.parentElement) {
      panel.insertBefore(input, wrapper)
      wrapper.remove()
    }
    binding = null
  }

  const bind = () => {
    if (disposed) return
    const panel = view.dom.querySelector('.cm-panel.cm-search') as HTMLElement | null
    if (!panel) {
      unbind()
      return
    }
    if (binding?.panel === panel) return

    unbind()

    const input = panel.querySelector('input[name=search]') as HTMLInputElement | null
    if (!input) return

    const toggles = ['case', 're', 'word']
      .map((name) => panel.querySelector(`input[name=${name}]`) as HTMLInputElement | null)
      .filter((el): el is HTMLInputElement => !!el)

    // 包装输入框，把计数嵌到输入框内部右端。
    // 移动 DOM 节点可能丢失焦点，移动后恢复（搜索面板打开时输入框是聚焦的）。
    const wasFocused = document.activeElement === input
    const wrapper = document.createElement('span')
    wrapper.className = 'cm-search-input-wrap'
    panel.insertBefore(wrapper, input)
    wrapper.appendChild(input)
    if (wasFocused) input.focus()

    const countEl = document.createElement('span')
    countEl.className = 'cm-search-count'
    wrapper.appendChild(countEl)

    binding = { panel, wrapper, input, toggles, countEl, timer: 0 }
    input.addEventListener('input', onInput)
    toggles.forEach((toggle) => toggle.addEventListener('change', onToggle))
    update()
  }

  const observer = new MutationObserver(bind)
  observer.observe(view.dom, { childList: true, subtree: true })

  // 选区/文档变化时刷新当前序号（只读编辑器同样适用）。
  const refreshOnUpdate = EditorView.updateListener.of((update) => {
    if (update.selectionSet || update.docChanged) schedule()
  })
  view.dispatch({ effects: StateEffect.appendConfig.of(refreshOnUpdate) })

  bind()

  return () => {
    disposed = true
    observer.disconnect()
    unbind()
  }
}
