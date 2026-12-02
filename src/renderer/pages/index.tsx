import { closeSearchPanel, openSearchPanel, SearchQuery, setSearchQuery } from '@codemirror/search'
import events from '@common/events'
import About from '@renderer/components/About'
import DomFindBar from '@renderer/components/DomFindBar'
import EditHostsInfo from '@renderer/components/EditHostsInfo'
import History from '@renderer/components/History'
import LeftPanel from '@renderer/components/LeftPanel'
import LeftSidebar from '@renderer/components/LeftSidebar'
import Loading from '@renderer/components/Loading'
import MainPanel from '@renderer/components/MainPanel'
import PreferencePanel from '@renderer/components/Pref'
import DataDirRecoveryModal, { DataDirRecovery } from '@renderer/components/Pref/DataDirRecoveryModal'
import ResizeHandle from '@renderer/components/ResizeHandle'
import RightPanel from '@renderer/components/RightPanel'
import SetWriteMode from '@renderer/components/SetWriteMode'
import UpdateDialog from '@renderer/components/UpdateDialog'
import { actions, agent } from '@renderer/core/agent'
import { getAllFindViews, getActiveFindView } from '@renderer/core/editorFindRegistry'
import { showErrorNotification } from '@renderer/core/notify'
import useOnBroadcast from '@renderer/core/useOnBroadcast'
import useConfigs from '@renderer/models/useConfigs'
import useResolvedTheme from '@renderer/models/useResolvedTheme'
import { getFindSession } from '@renderer/utils/findSession'
import { applyThemeToBody, normalizeTheme } from '@renderer/utils/theme'
import clsx from 'clsx'
import { useEffect, useRef, useState } from 'react'
import TopBar from '../components/TopBar'
import useHostsData from '../models/useHostsData'
import useI18n from '../models/useI18n'
import styles from './index.module.scss'

const LEFT_SIDEBAR_WIDTH = 40
const BODY_PADDING_RIGHT = 8
const PANEL_MIN_WIDTH = 100

const clampPanel = (value: number) =>
  Math.round(Math.min(Math.max(value, PANEL_MIN_WIDTH), window.innerWidth * 0.5))

const MainPage = () => {
  const [loading, setLoading] = useState(true)
  const [dataDirRecovery, setDataDirRecovery] = useState<DataDirRecovery | null>(null)
  const [defaultDataDir, setDefaultDataDir] = useState('')
  const mainWindowReadySentRef = useRef(false)
  const { setLocale, i18n, lang } = useI18n()
  const { loadHostsData, currentHosts } = useHostsData()
  const { configs, loadConfigs, updateConfigs } = useConfigs()
  const [leftWidth, setLeftWidth] = useState(0)
  const [rightWidth, setRightWidth] = useState(240)
  const [leftShow, setLeftShow] = useState(true)
  const [rightShow, setRightShow] = useState(false)
  const [dragging, setDragging] = useState(false)
  const [useSystemWindowFrame, setSystemFrame] = useState(false)
  const [domFindOpen, setDomFindOpen] = useState(false)
  const resolvedTheme = useResolvedTheme(configs?.theme)
  const init = async () => {
    // v5: migration is handled automatically by the Rust backend on startup.
    // Resolve the data-dir recovery state BEFORE loading or rendering any
    // data. While in recovery the active root is a fallback default, so a
    // slow status call must not let the main view flash that fallback data
    // (or let the user act on it) before the recovery dialog mounts. Awaited;
    // a failure here just falls through to a normal load.
    try {
      const status = await actions.getDataDirStatus()
      if (status?.recovery) {
        setDataDirRecovery(status.recovery)
        setDefaultDataDir(status.default_dir || '')
        // In recovery we show ONLY the (non-closeable) recovery dialog — don't
        // load or render the fallback root's data at all.
        setLoading(false)
        return
      }
    } catch (e) {
      console.error(e)
    }
    try {
      await loadHostsData()
    } finally {
      setLoading(false)
    }
  }

  const onConfigsUpdate = async () => {
    if (!configs) return

    setLocale(configs.locale)
    setLeftWidth(configs.left_panel_width)
    setRightWidth(configs.right_panel_width)
    setLeftShow(configs.left_panel_show)
    setRightShow(configs.right_panel_show)
    setSystemFrame(configs.use_system_window_frame)

    await agent.darkModeToggle(normalizeTheme(configs.theme))
  }

  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect -- async startup: recovery/loading state is set after awaiting the backend status
    init().catch((e) => console.error(e))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect -- apply config side effects (locale, layout, theme) to local state and DOM
    onConfigsUpdate().catch((e) => console.error(e))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [configs])

  useEffect(() => {
    if (!configs) return

    applyThemeToBody(resolvedTheme, [`platform-${agent.platform}`])
  }, [configs, resolvedTheme])

  useEffect(() => {
    if (loading || !configs || mainWindowReadySentRef.current) return

    mainWindowReadySentRef.current = true
    window.setTimeout(() => {
      Promise.resolve(agent.broadcast(events.main_window_ready)).catch((e) => console.error(e))
    }, 0)
  }, [configs, loading])

  // Ctrl/Cmd+F：有可见编辑器时用编辑器搜索面板（搜索全文、支持替换）；
  // 没有编辑器时（Markdown 预览、历史列表等）打开页面级查找条。
  useEffect(() => {
    // 两种查找面板互斥：打开编辑器面板时关掉页面查找条，反之亦然。
    const runFind = () => {
      const view = getActiveFindView()
      if (view) {
        setDomFindOpen(false)
        // 带上最近一次查找会话（可能来自页面查找条）。
        const session = getFindSession()
        if (session.query) {
          view.dispatch({
            effects: setSearchQuery.of(
              new SearchQuery({
                search: session.query,
                caseSensitive: session.caseSensitive,
                regexp: session.regexp,
                wholeWord: session.wholeWord,
              }),
            ),
          })
        }
        openSearchPanel(view)
        return
      }

      for (const editorView of getAllFindViews()) {
        closeSearchPanel(editorView)
      }
      setDomFindOpen(true)
    }

    const onKeyDown = (e: KeyboardEvent) => {
      const isMod = agent.platform === 'darwin' ? e.metaKey : e.ctrlKey
      if (!isMod || e.altKey || e.shiftKey) return
      if (e.key.toLowerCase() !== 'f') return

      e.preventDefault()
      e.stopPropagation()
      runFind()
    }

    // 顶栏搜索按钮与 Ctrl+F 走同一入口。
    const onFindRequest = () => runFind()

    window.addEventListener('keydown', onKeyDown, true)
    window.addEventListener('swh-find', onFindRequest)
    return () => {
      window.removeEventListener('keydown', onKeyDown, true)
      window.removeEventListener('swh-find', onFindRequest)
    }
  }, [])

  // 视图切换时把查找无感迁移到对应组件（查询词保留）：
  // 编辑器可见 → 编辑器搜索面板；编辑器不可见（Markdown 预览等）→ 页面查找条。
  const currentHostsId = currentHosts?.id
  const showContent = currentHosts?.show_content !== false
  const mdViewMode = configs?.md_view_mode
  useEffect(() => {
    const timer = window.setTimeout(() => {
      const visibleView = getActiveFindView()

      if (visibleView) {
        if (domFindOpen) {
          setDomFindOpen(false)
          const session = getFindSession()
          if (session.query) {
            visibleView.dispatch({
              effects: setSearchQuery.of(
                new SearchQuery({
                  search: session.query,
                  caseSensitive: session.caseSensitive,
                  regexp: session.regexp,
                  wholeWord: session.wholeWord,
                }),
              ),
            })
          }
          openSearchPanel(visibleView)
          // 迁移面板时不抢焦点：用户可能正从预览切回源码继续编辑。
          visibleView.focus()
        }
        return
      }

      // 编辑器不可见：把仍开着的编辑器面板迁移到页面查找条。
      const hiddenPanelView = getAllFindViews().find(
        (view) => view.dom.isConnected && view.dom.querySelector('.cm-panel.cm-search'),
      )
      if (hiddenPanelView) {
        closeSearchPanel(hiddenPanelView)
        setDomFindOpen(true)
      }
    }, 350)

    return () => window.clearTimeout(timer)
  }, [currentHostsId, showContent, mdViewMode, domFindOpen])


  useOnBroadcast(events.toggle_left_panel, (show: boolean) => {
    setLeftShow(show)
    updateConfigs({ left_panel_show: show }).catch((e) => console.error(e))
  })
  useOnBroadcast(events.toggle_right_panel, (show: boolean) => {
    setRightShow(show)
    updateConfigs({ right_panel_show: show }).catch((e) => console.error(e))
  })

  // Backend rolls back http_api_on when bind() fails (e.g. port is in
  // use). Surface a toast and reload configs so the preferences pane's
  // toggle snaps back from "on" to "off" instead of lying about state.
  useOnBroadcast(
    events.http_api_start_failed,
    (errorMsg: string) => {
      showErrorNotification({
        title: lang.fail,
        message: i18n.trans('http_api_start_failed', [errorMsg ?? '']),
      })
      loadConfigs().catch((e) => console.error(e))
    },
    [lang, i18n],
  )

  const widthsRef = useRef({ left: leftWidth, right: rightWidth })
  const updateConfigsRef = useRef(updateConfigs)
  useEffect(() => {
    widthsRef.current.left = leftWidth
    widthsRef.current.right = rightWidth
    updateConfigsRef.current = updateConfigs
  })

  useEffect(() => {
    const onResize = () => {
      const max = window.innerWidth * 0.5
      const patch: { left_panel_width?: number; right_panel_width?: number } = {}
      if (widthsRef.current.left > max) {
        const lw = clampPanel(widthsRef.current.left)
        patch.left_panel_width = lw
        setLeftWidth(lw)
      }
      if (widthsRef.current.right > max) {
        const rw = clampPanel(widthsRef.current.right)
        patch.right_panel_width = rw
        setRightWidth(rw)
      }
      if (Object.keys(patch).length > 0) {
        updateConfigsRef.current(patch).catch((e) => console.error(e))
      }
    }
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])

  const mainView = (
    <div
      className={styles.root}
      style={{ '--swh-left-sidebar-width': `${LEFT_SIDEBAR_WIDTH}px` } as React.CSSProperties}
    >
      <TopBar
        showLeftPanel={leftShow}
        showRightPanel={rightShow}
        useSystemWindowFrame={useSystemWindowFrame}
      />

      <div className={clsx(styles.body, { [styles.dragging]: dragging })}>
        <div className={styles.left_sidebar} style={{ width: LEFT_SIDEBAR_WIDTH }}>
          <LeftSidebar showLeftPanel={leftShow} />
        </div>
        <div
          className={styles.left}
          style={{
            width: leftWidth,
            left: leftShow ? LEFT_SIDEBAR_WIDTH : -leftWidth,
          }}
        >
          <LeftPanel width={leftWidth} />
          {leftShow && (
            <ResizeHandle
              side="left"
              current={leftWidth}
              min={PANEL_MIN_WIDTH}
              onResize={setLeftWidth}
              onResizeEnd={(w) => {
                updateConfigs({ left_panel_width: w }).catch((e) => console.error(e))
              }}
              onDragStart={() => setDragging(true)}
              onDragEnd={() => setDragging(false)}
            />
          )}
        </div>
        <div
          className={clsx(styles.main)}
          style={
            {
              left: LEFT_SIDEBAR_WIDTH + (leftShow ? leftWidth : 0),
              right: BODY_PADDING_RIGHT + (rightShow ? rightWidth : 0),
              '--editor-radius-left': leftShow ? '0' : 'var(--swh-border-radius)',
              '--editor-radius-right': rightShow ? '0' : 'var(--swh-border-radius)',
            } as React.CSSProperties
          }
        >
          <MainPanel />
          <DomFindBar
            open={domFindOpen}
            onClose={() => setDomFindOpen(false)}
            revision={currentHosts?.id}
          />
        </div>
        <div
          className={styles.right_panel}
          data-testid="right-panel"
          data-open={rightShow}
          style={{
            width: rightWidth,
            right: rightShow ? BODY_PADDING_RIGHT : -rightWidth,
          }}
        >
          {rightShow && (
            <ResizeHandle
              side="right"
              current={rightWidth}
              min={PANEL_MIN_WIDTH}
              onResize={setRightWidth}
              onResizeEnd={(w) => {
                updateConfigs({ right_panel_width: w }).catch((e) => console.error(e))
              }}
              onDragStart={() => setDragging(true)}
              onDragEnd={() => setDragging(false)}
            />
          )}
          <RightPanel />
        </div>
        <div className={styles.body_frame} />
      </div>

      <EditHostsInfo />
      <SetWriteMode />
      <PreferencePanel />
      <History />
      <UpdateDialog />
      <About />
    </div>
  )

  // Render the recovery dialog at a stable top level. While in recovery, show
  // ONLY the dialog — never the main view over the fallback default root's
  // data. Otherwise gate the main view on the initial load.
  return (
    <>
      {dataDirRecovery ? null : loading ? <Loading /> : mainView}
      <DataDirRecoveryModal recovery={dataDirRecovery} defaultDir={defaultDataDir} />
    </>
  )
}

export default MainPage
