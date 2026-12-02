/**
 * @author: oldj
 * @homepage: https://oldj.net
 */

import logo from '@/assets/logo@4x.png'
import events from '@common/events'
import { flatten } from '@common/hostsFn'
import { isMarkdownEntry } from '@common/markdown'
import type { IHostsListObject } from '@common/data'
import { ActionIcon, Badge, Box, Divider, Flex, SegmentedControl, TextInput } from '@mantine/core'
import ItemIcon from '@renderer/components/ItemIcon'
import SwitchButton from '@renderer/components/SwitchButton'
import { actions, agent } from '@renderer/core/agent'
import useOnBroadcast from '@renderer/core/useOnBroadcast'
import useConfigs from '@renderer/models/useConfigs'
import { listSearchAtom, mdOutlineShowAtom } from '@renderer/stores/ui'
import useHostsData from '@renderer/models/useHostsData'
import useI18n from '@renderer/models/useI18n'
import {
  IconChevronsDown,
  IconChevronsUp,
  IconLayoutSidebarLeftCollapse,
  IconLayoutSidebarLeftExpand,
  IconLayoutSidebarRightCollapse,
  IconLayoutSidebarRightExpand,
  IconListTree,
  IconMinus,
  IconPlus,
  IconSearch,
  IconSquare,
  IconX,
} from '@tabler/icons-react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import clsx from 'clsx'
import { useAtom } from 'jotai'
import { useEffect, useState } from 'react'
import styles from './index.module.scss'

interface IProps {
  showLeftPanel: boolean
  showRightPanel: boolean
  useSystemWindowFrame: boolean
}

/// 递归设置所有文件夹的折叠状态。
const setFoldersCollapsed = (
  list: IHostsListObject[],
  collapsed: boolean,
): IHostsListObject[] =>
  list.map((item) => {
    if (item.type !== 'folder') return item
    return {
      ...item,
      is_collapsed: collapsed,
      children: item.children ? setFoldersCollapsed(item.children, collapsed) : item.children,
    }
  })

const TopBar = (props: IProps) => {
  const { showLeftPanel, showRightPanel } = props
  const { lang } = useI18n()
  const { isHostsInTrashcan, currentHosts, isReadOnly, hostsData, setList } = useHostsData()
  const { configs, updateConfigs } = useConfigs()
  // 大纲开关只在本会话生效：每次启动默认关闭。
  const [mdOutlineShow, setMdOutlineShow] = useAtom(mdOutlineShowAtom)
  // 左侧列表按名称搜索。
  const [listSearch, setListSearch] = useAtom(listSearchAtom)
  const [listSearchOpen, setListSearchOpen] = useState(false)
  const [isOn, setIsOn] = useState(!!currentHosts?.on)
  // Markdown 条目才显示「预览 | 预编 | 编辑」切换；模式全局记住（配置项）。
  const isMd = isMarkdownEntry(currentHosts)
  const mdViewMode =
    configs?.md_view_mode === 'source'
      ? 'source'
      : configs?.md_view_mode === 'preview-edit'
        ? 'preview-edit'
        : 'preview'
  const iconSize = 20
  const iconStroke = 1.5

  const showToggleSwitch =
    !showLeftPanel && currentHosts && !isHostsInTrashcan(currentHosts.id)
  const showAppBrand = agent.platform !== 'darwin'
  const showWindowControls = agent.platform !== 'darwin'
  const currentTitle = currentHosts ? currentHosts.title || lang.untitled : lang.system_hosts
  // 有任意文件夹处于展开状态 → 按钮执行「折叠全部」。
  const hasExpandedFolder = flatten(hostsData.list).some(
    (item) => item.type === 'folder' && !!item.children?.length && !item.is_collapsed,
  )

  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect -- mirror prop into local optimistic state; also set by useOnBroadcast
    setIsOn(!!currentHosts?.on)
  }, [currentHosts])

  useOnBroadcast(
    events.set_hosts_on_status,
    (id: string, on: boolean) => {
      if (currentHosts && currentHosts.id === id) {
        setIsOn(on)
      }
    },
    [currentHosts],
  )

  return (
    <div
      className={clsx(styles.root, showAppBrand && styles.with_app_brand)}
      data-tauri-drag-region
    >
      <div className={styles.left_cluster} data-tauri-drag-region>
        {showAppBrand ? (
          <div
            className={styles.app_brand}
            data-testid="titlebar-brand"
            data-tauri-drag-region
          >
            <span
              className={styles.app_logo_slot}
              data-testid="titlebar-logo-slot"
              data-tauri-drag-region
            >
              <img className={styles.app_logo} src={logo} alt="" data-testid="titlebar-logo" />
            </span>
            <span className={styles.app_title} data-tauri-drag-region>
              {lang._app_name}
            </span>
          </div>
        ) : null}

        <Flex align="center" justify="center" gap={8}>
          <ActionIcon
            aria-label="Toggle sidebar"
            onClick={() => {
              agent.broadcast(events.toggle_left_panel, !showLeftPanel)
            }}
            variant="subtle"
            color="gray"
          >
            {showLeftPanel ? (
              <IconLayoutSidebarLeftCollapse size={iconSize} stroke={iconStroke} />
            ) : (
              <IconLayoutSidebarLeftExpand size={iconSize} stroke={iconStroke} />
            )}
          </ActionIcon>
          <ActionIcon
            aria-label="Add"
            onClick={() => agent.broadcast(events.add_new)}
            variant="subtle"
            color="gray"
          >
            <IconPlus size={iconSize} stroke={iconStroke} />
          </ActionIcon>
          <ActionIcon
            aria-label={hasExpandedFolder ? lang.collapse_all : lang.expand_all}
            onClick={() => {
              setList(setFoldersCollapsed(hostsData.list, hasExpandedFolder)).catch((e) =>
                console.error(e),
              )
            }}
            variant="subtle"
            color="gray"
            data-testid="toggle-all-folders"
          >
            {hasExpandedFolder ? (
              <IconChevronsUp size={iconSize} stroke={iconStroke} />
            ) : (
              <IconChevronsDown size={iconSize} stroke={iconStroke} />
            )}
          </ActionIcon>

          {listSearchOpen ? (
            <TextInput
              size="xs"
              autoFocus
              value={listSearch}
              onChange={(e) => setListSearch(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === 'Escape') {
                  setListSearch('')
                  setListSearchOpen(false)
                }
              }}
              placeholder={lang.search}
              leftSection={<IconSearch size={14} stroke={1.5} />}
              rightSection={
                <ActionIcon
                  size="xs"
                  variant="subtle"
                  color="gray"
                  aria-label={lang.close}
                  onClick={() => {
                    setListSearch('')
                    setListSearchOpen(false)
                  }}
                >
                  <IconX size={12} />
                </ActionIcon>
              }
              style={{ width: 190 }}
              data-testid="list-search-input"
            />
          ) : (
            <ActionIcon
              aria-label={lang.search}
              title={lang.search}
              variant="subtle"
              color="gray"
              data-testid="list-search-button"
              onClick={() => setListSearchOpen(true)}
            >
              <IconSearch size={iconSize} stroke={iconStroke} />
            </ActionIcon>
          )}
        </Flex>
      </div>

      <Box
        className={styles.title_wrapper}
        data-testid="titlebar-current-title"
        data-tauri-drag-region
      >
        <Flex className={styles.title} gap={8} align="center" justify="center">
          {currentHosts ? (
            <>
              <span className={styles.hosts_icon} data-testid="titlebar-current-icon">
                <ItemIcon type={currentHosts.type} isCollapsed={!currentHosts.folder_open} />
              </span>
              <span
                className={styles.hosts_title}
                title={currentTitle}
                data-testid="titlebar-current-title-text"
              >
                {currentTitle}
              </span>
            </>
          ) : (
            <>
              <span className={styles.hosts_icon} data-testid="titlebar-current-icon">
                <ItemIcon type="system" />
              </span>
              <span
                className={styles.hosts_title}
                title={currentTitle}
                data-testid="titlebar-current-title-text"
              >
                {currentTitle}
              </span>
            </>
          )}

          {isReadOnly(currentHosts) ? (
            <Badge
              variant="light"
              color="gray"
              size="sm"
              radius="sm"
              tt="none"
              className={styles.read_only}
            >
              {lang.read_only}
            </Badge>
          ) : null}
        </Flex>
      </Box>

      <Flex align="center" justify="flex-end" gap={8}>
        {showToggleSwitch ? (
          <Flex align="center" mr="12px">
            <SwitchButton
              ariaLabel="Toggle current hosts"
              on={isOn}
              onChange={(on) => {
                setIsOn(on)
                if (currentHosts) agent.broadcast(events.toggle_item, currentHosts.id, on)
              }}
            />
          </Flex>
        ) : null}
        {isMd ? (
          <ActionIcon
            aria-label="Markdown outline"
            variant={mdOutlineShow ? 'light' : 'subtle'}
            color="gray"
            onClick={() => setMdOutlineShow((v) => !v)}
            data-testid="md-outline-toggle"
          >
            <IconListTree size={iconSize} stroke={iconStroke} />
          </ActionIcon>
        ) : null}
        {isMd ? (
          <Box data-testid="md-view-toggle">
            <SegmentedControl
              size="xs"
              aria-label="Markdown view mode"
              value={mdViewMode}
              onChange={(v) => {
                updateConfigs({
                  md_view_mode: v as 'preview' | 'preview-edit' | 'source',
                }).catch((e) => console.error(e))
              }}
              data={[
                { value: 'preview', label: lang.preview },
                { value: 'preview-edit', label: lang.preview_edit },
                { value: 'source', label: lang.edit },
              ]}
            />
          </Box>
        ) : null}
        <ActionIcon
          aria-label={lang.find}
          title={lang.find}
          onClick={() => {
            // 与 Ctrl+F 相同的查找入口：由主页面根据当前视图打开对应组件。
            window.dispatchEvent(new CustomEvent('swh-find'))
          }}
          variant="subtle"
          color="gray"
        >
          <IconSearch size={iconSize} stroke={iconStroke} />
        </ActionIcon>
        <ActionIcon
          aria-label="Toggle right panel"
          onClick={() => {
            agent.broadcast(events.toggle_right_panel, !showRightPanel)
          }}
          variant="subtle"
          color="gray"
        >
          {showRightPanel ? (
            <IconLayoutSidebarRightCollapse size={iconSize} stroke={iconStroke} />
          ) : (
            <IconLayoutSidebarRightExpand size={iconSize} stroke={iconStroke} />
          )}
        </ActionIcon>

        {showWindowControls ? (
          <>
            <Divider orientation="vertical" my={6} mx={4} />
            <ActionIcon
              aria-label="Minimize"
              variant="subtle"
              color="gray"
              onClick={() => getCurrentWindow().minimize()}
            >
              <IconMinus size={iconSize} stroke={iconStroke} />
            </ActionIcon>
            <ActionIcon
              aria-label="Maximize"
              variant="subtle"
              color="gray"
              onClick={() => getCurrentWindow().toggleMaximize()}
            >
              <IconSquare size={iconSize - 4} stroke={iconStroke} />
            </ActionIcon>
            <ActionIcon
              aria-label="Close window"
              variant="subtle"
              color="gray"
              onClick={() => actions.closeMainWindow()}
            >
              <IconX size={iconSize} stroke={iconStroke} />
            </ActionIcon>
          </>
        ) : null}
      </Flex>
    </div>
  )
}

export default TopBar
