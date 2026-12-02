import { EditorView } from '@codemirror/view'
import { setFindSession } from '@renderer/utils/findSession'
import { loadFindHistory, pushFindHistory, removeFindHistory } from '@renderer/utils/searchHistory'

interface PanelBinding {
  panel: HTMLElement
  input: HTMLInputElement
  toggles: HTMLInputElement[]
  dropdown: HTMLElement
  hideTimer: number
}

/// 给 CodeMirror 搜索面板的输入框加「搜索历史」下拉，
/// 与页面查找条共享同一份 localStorage 记录。
export function attachFindHistory(view: EditorView): () => void {
  let binding: PanelBinding | null = null
  let disposed = false

  const hide = () => {
    if (!binding) return
    binding.dropdown.style.display = 'none'
  }

  /// `showAll`：点击输入框时展示全部历史（含与当前输入相同的项）；
  /// 默认过滤掉与输入相同的项，避免下拉里出现重复内容。
  const show = (showAll = false) => {
    if (!binding) return

    const all = loadFindHistory()
    const history = showAll ? all : all.filter((item) => item !== binding!.input.value)
    if (history.length === 0) {
      hide()
      return
    }

    binding.dropdown.replaceChildren(
      ...history.map((item) => {
        const row = document.createElement('div')
        row.className = 'cm-search-history-row'

        const button = document.createElement('button')
        button.type = 'button'
        button.className = 'cm-search-history-item'
        button.textContent = item
        // 保持输入框焦点，避免点击下拉时先触发 blur。
        button.addEventListener('mousedown', (event) => event.preventDefault())
        button.addEventListener('click', () => {
          if (!binding) return
          binding.input.value = item
          // 触发 CodeMirror 面板的 commit（监听 change/keyup）与计数刷新。
          binding.input.dispatchEvent(new Event('change', { bubbles: true }))
          binding.input.dispatchEvent(new Event('input', { bubbles: true }))
          binding.input.focus()
          hide()
        })

        const remove = document.createElement('button')
        remove.type = 'button'
        remove.className = 'cm-search-history-delete'
        remove.textContent = '×'
        remove.setAttribute('aria-label', `delete ${item}`)
        remove.addEventListener('mousedown', (event) => event.preventDefault())
        remove.addEventListener('click', () => {
          removeFindHistory(item)
          if (binding) show(false)
        })

        row.append(button, remove)
        return row
      }),
    )
    binding.dropdown.style.display = 'block'
  }

  const scheduleHide = () => {
    if (!binding) return
    window.clearTimeout(binding.hideTimer)
    binding.hideTimer = window.setTimeout(hide, 150)
  }

  const remember = () => {
    if (!binding) return
    pushFindHistory(binding.input.value)
  }

  // 把面板里的查询与选项同步到共享会话，供视图切换时迁移。
  const syncSession = () => {
    if (!binding) return
    const checked = (name: string) =>
      (binding!.panel.querySelector(`input[name=${name}]`) as HTMLInputElement | null)?.checked ??
      false

    setFindSession({
      query: binding.input.value,
      caseSensitive: checked('case'),
      regexp: checked('re'),
      wholeWord: checked('word'),
    })
  }

  const onInput = () => {
    syncSession()
    // 输入变化时按当前值刷新历史过滤（排除与输入相同的项）。
    if (binding && document.activeElement === binding.input) show(false)
  }
  const onToggleChange = () => syncSession()

  const onFocus = () => show(false)
  const onClick = () => show(true)
  const onBlur = () => {
    // 输入后直接点别处（未按 Enter）也记入历史。
    remember()
    scheduleHide()
  }
  const onKeyDown = (event: KeyboardEvent) => {
    // 输入法确认候选词的 Enter/Escape 不触发记录或隐藏。
    if (event.isComposing || event.keyCode === 229) return
    if (event.key === 'Enter') remember()
    else if (event.key === 'Escape') hide()
  }

  const unbind = () => {
    if (!binding) return
    window.clearTimeout(binding.hideTimer)
    binding.input.removeEventListener('focus', onFocus)
    binding.input.removeEventListener('click', onClick)
    binding.input.removeEventListener('blur', onBlur)
    binding.input.removeEventListener('keydown', onKeyDown)
    binding.input.removeEventListener('input', onInput)
    binding.toggles.forEach((toggle) => toggle.removeEventListener('change', onToggleChange))
    binding.dropdown.remove()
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
    const wrapper = panel.querySelector('.cm-search-input-wrap') as HTMLElement | null
    if (!input || !wrapper) return

    // 禁用 WebView2/Chromium 原生表单自动填充的「保存的信息」下拉，
    // 历史记录统一走我们自己的下拉。
    input.setAttribute('autocomplete', 'off')
    input.setAttribute('spellcheck', 'false')
    ;(panel.querySelector('input[name=replace]') as HTMLInputElement | null)?.setAttribute(
      'autocomplete',
      'off',
    )

    const dropdown = document.createElement('div')
    dropdown.className = 'cm-search-history'
    dropdown.style.display = 'none'
    wrapper.appendChild(dropdown)

    const toggles = ['case', 're', 'word']
      .map((name) => panel.querySelector(`input[name=${name}]`) as HTMLInputElement | null)
      .filter((el): el is HTMLInputElement => !!el)

    binding = { panel, input, toggles, dropdown, hideTimer: 0 }
    input.addEventListener('focus', onFocus)
    input.addEventListener('click', onClick)
    input.addEventListener('blur', onBlur)
    input.addEventListener('keydown', onKeyDown)
    input.addEventListener('input', onInput)
    toggles.forEach((toggle) => toggle.addEventListener('change', onToggleChange))

    // 面板刚打开时输入框已聚焦，直接展示历史。
    if (document.activeElement === input) show(false)
  }

  const observer = new MutationObserver(bind)
  observer.observe(view.dom, { childList: true, subtree: true })
  bind()

  return () => {
    disposed = true
    observer.disconnect()
    unbind()
  }
}
