/**
 * @author: oldj
 * @homepage: https://oldj.net
 */

import { IHostsListObject, IOperationResult } from '@common/data'
import events from '@common/events'
import { findItemById, flatten, getNextSelectedItem, setOnStateOfItem } from '@common/hostsFn'
import { IFindShowSourceParam } from '@common/types'
import ItemIcon from '@renderer/components/ItemIcon'
import { Tree } from '@renderer/components/Tree'
import { actions, agent } from '@renderer/core/agent'
import { showErrorNotification, showSuccessNotification } from '@renderer/core/notify'
import useOnBroadcast from '@renderer/core/useOnBroadcast'
import useConfigs from '@renderer/models/useConfigs'
import useHostsData from '@renderer/models/useHostsData'
import useI18n from '@renderer/models/useI18n'
import { listSearchAtom } from '@renderer/stores/ui'
import clsx from 'clsx'
import { useAtom } from 'jotai'
import { useEffect, useMemo, useRef, useState } from 'react'
import { BiChevronRight } from 'react-icons/bi'
import styles from './index.module.scss'
import ListItem from './ListItem'

interface Props {
  isTray?: boolean
}

const List = (props: Props) => {
  const { isTray } = props
  const { hostsData, loadHostsData, setList, patchHostsNode, currentHosts, setCurrentHosts } =
    useHostsData()
  const { configs } = useConfigs()
  const { lang } = useI18n()
  const [selectedIds, setSelectedIds] = useState<string[]>(
    isTray ? [] : [currentHosts?.id || '0'],
  )
  const [showList, setShowList] = useState<IHostsListObject[]>([])
  const [listSearch] = useAtom(listSearchAtom)
  const searchKeyword = isTray ? '' : listSearch.trim().toLowerCase()
  // 按名称过滤列表：保留标题匹配的节点；文件夹只要有匹配的后代就保留并展开。
  const visibleList = useMemo(() => {
    if (!searchKeyword) return showList

    const walk = (items: IHostsListObject[]): IHostsListObject[] => {
      const out: IHostsListObject[] = []
      for (const item of items) {
        const title = String(item.title ?? '').toLowerCase()
        const children = item.children ? walk(item.children) : undefined
        if (title.includes(searchKeyword) || (children && children.length > 0)) {
          out.push({
            ...item,
            ...(children ? { children, is_collapsed: false } : {}),
          })
        }
      }
      return out
    }

    return walk(showList)
  }, [showList, searchKeyword])
  const remoteContentApplyRef = useRef({
    isApplying: false,
    pendingIds: new Set<string>(),
  })

  useEffect(() => {
    /* eslint-disable react-hooks/set-state-in-effect -- showList also mutated by drag onChange; keep as state synced from hostsData */
    if (!isTray) {
      setShowList([
        {
          id: '0',
          title: lang.system_hosts,
          is_sys: true,
        },
        ...hostsData.list,
      ])
    } else {
      setShowList([...hostsData.list])
    }
    /* eslint-enable react-hooks/set-state-in-effect */
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hostsData])

  useEffect(() => {
    if (isTray || !currentHosts) return
    if (!hostsData.trashcan.find((item) => item.data.id === currentHosts.id)) return

    // eslint-disable-next-line react-hooks/set-state-in-effect -- clear selection when current item moves to trashcan
    setSelectedIds([])
  }, [currentHosts, hostsData.trashcan, isTray])

  const onToggleItem = async (id: string, on: boolean) => {
    if (!configs?.write_mode) {
      agent.broadcast(events.show_set_write_mode, { id, on })
      return
    }

    const newList = setOnStateOfItem(
      hostsData.list,
      id,
      on,
      configs?.choice_mode ?? 0,
      configs?.multi_chose_folder_switch_all ?? false,
    )

    // 下载型/触发型方案（as_hosts=false）的内容不进入系统 hosts，
    // 开关它们不需要重写 hosts 文件——只更新列表状态即可。
    const item = findItemById(newList, id)
    if (item?.as_hosts === false) {
      await setList(newList)
      agent.broadcast(events.set_hosts_on_status, id, on)
      agent.broadcast(events.tray_list_updated)
      return
    }

    const success = await writeHostsToSystem(newList)
    if (success) {
      agent.broadcast(events.set_hosts_on_status, id, on)
    } else {
      agent.broadcast(events.set_hosts_on_status, id, !on)
    }
  }

  const writeHostsToSystem = async (list?: IHostsListObject[]): Promise<boolean> => {
    if (!Array.isArray(list)) {
      list = hostsData.list
    }

    const content: string = await actions.getContentOfList(list)
    const result = await actions.setSystemHosts(content)
    if (result.success) {
      try {
        await setList(list)
      } catch (e) {
        console.error(e)
      }

      if (currentHosts) {
        const hosts = findItemById(list, currentHosts.id)
        if (hosts) {
          agent.broadcast(events.set_hosts_on_status, currentHosts.id, hosts.on)
        }
      }
    } else {
      // `cancelled` means the user dismissed the OS auth prompt — that's
      // intentional, not an error worth a toast. Other failures surface
      // through the standard error notification.
      await loadHostsData().catch((e) => console.error(e))
      if (result.code !== 'cancelled') {
        const errDesc =
          result.code === 'no_access' ? lang.no_access_to_hosts : result.message || lang.fail
        showErrorNotification({ title: lang.fail, message: errDesc })
        console.error(errDesc)
      }
    }

    await agent.broadcast(events.tray_list_updated)

    return result.success
  }

  const applyChangedRemoteHostsToSystem = async (ids: string[]) => {
    if (isTray) return

    const applyState = remoteContentApplyRef.current
    for (const id of ids) {
      if (id) applyState.pendingIds.add(id)
    }
    if (applyState.pendingIds.size === 0 || applyState.isApplying) {
      return
    }

    applyState.isApplying = true
    try {
      while (applyState.pendingIds.size > 0) {
        const changedIds = Array.from(applyState.pendingIds)
        applyState.pendingIds.clear()

        const list: IHostsListObject[] = await actions.getList()
        const hasEnabledChangedHosts = changedIds.some((id) => {
          const hosts = findItemById(list, id)
          // 仅抓取/触发（as_hosts = false）的方案永不触发系统 hosts 重写
          return !!hosts?.on && hosts.as_hosts !== false
        })
        if (!hasEnabledChangedHosts) continue

        await writeHostsToSystem(list)
      }
    } catch (e) {
      console.error(e)
    } finally {
      applyState.isApplying = false
    }

    // Race guard: an event arriving after `while` exits but before we
    // clear `isApplying` would have early-returned (saw isApplying=true)
    // and left ids stranded in pendingIds. Re-trigger if so.
    if (applyState.pendingIds.size > 0) {
      applyChangedRemoteHostsToSystem([]).catch((e) => console.error(e))
    }
  }

  useOnBroadcast(
    events.toggle_item,
    (id: string, on: boolean) => {
      if (isTray) return
      onToggleItem(id, on)
    },
    [hostsData, configs, isTray],
  )
  useOnBroadcast(
    events.tray_list_updated,
    () => {
      if (!isTray) return
      loadHostsData()
    },
    [isTray],
  )

  useOnBroadcast(
    events.move_to_trashcan,
    async (ids: string[]) => {
      await actions.moveManyToTrashcan(ids)
      await loadHostsData()

      if (currentHosts && ids.includes(currentHosts.id)) {
        // 选中删除指定节点后的兄弟节点
        const nextItem = getNextSelectedItem(hostsData.list, (i) => ids.includes(i.id))
        setCurrentHosts(nextItem || null)
        setSelectedIds(nextItem ? [nextItem.id] : [])
      }
    },
    [currentHosts, hostsData],
  )

  useOnBroadcast(
    events.select_hosts,
    async (id: string, waitMs: number = 0) => {
      if (isTray) return
      const hosts = findItemById(hostsData.list, id)
      if (!hosts) {
        if (waitMs > 0) {
          setTimeout(() => {
            agent.broadcast(events.select_hosts, id, waitMs - 50)
          }, 50)
        }
        return
      }

      setCurrentHosts(hosts)
      setSelectedIds([id])
    },
    [hostsData, isTray],
  )

  useOnBroadcast(events.reload_list, loadHostsData)

  // 刷新成功事件：把后端最新节点形态合并回主树，保持 hostsData.list
  // 与磁盘一致。手动刷新（refreshHosts）不广播 reload_list，若不同步，
  // 之后任一次 setList 全量保存都会把陈旧的 last_refresh_ms 写回磁盘，
  // 扫描器会误判到期而重复刷新。
  useOnBroadcast(
    events.hosts_refreshed,
    (refreshed: IHostsListObject) => {
      if (!refreshed?.id) return
      patchHostsNode(refreshed)
    },
    [patchHostsNode],
  )

  // 下载型方案完成/失败提示：成功通知每次触发都提示（用户明确要求），
    // 失败提示保留限频（60 秒）防止短间隔重试刷屏。
  const lastDownloadNotifyShownRef = useRef<Map<string, number>>(new Map())
  useOnBroadcast(
    events.download_done,
    (payload: { id?: string; success?: boolean; message?: string }) => {
      if (!payload?.success) {
        const now = Date.now()
        const key = payload?.id || 'all'
        const last = lastDownloadNotifyShownRef.current.get(key) || 0
        if (now - last < 60_000) return
        lastDownloadNotifyShownRef.current.set(key, now)
        showErrorNotification({
          title: lang.download,
          message: payload.message || lang.fail,
        })
        return
      }
      showSuccessNotification({
        title: lang.download,
        message: payload.message || lang.success,
      })
    },
    [lang],
  )

  // 自动刷新失败提示（限频：同一方案 60 秒内最多提示一次），
  // 让「刷新失败」与「没有运行」在界面上可区分。
  const lastRefreshFailShownRef = useRef<Map<string, number>>(new Map())
  useOnBroadcast(
    events.hosts_refresh_failed,
    (payload: IOperationResult & { id?: string }) => {
      const now = Date.now()
      const key = payload?.id || 'all'
      const last = lastRefreshFailShownRef.current.get(key) || 0
      if (now - last < 60_000) return
      lastRefreshFailShownRef.current.set(key, now)
      showErrorNotification({
        title: lang.auto_refresh,
        message: payload?.message || (payload?.code != null ? String(payload.code) : lang.fail),
      })
    },
    [lang],
  )

  useOnBroadcast(
    events.hosts_content_changed,
    (hostsId: string) => {
      applyChangedRemoteHostsToSystem([hostsId]).catch((e) => console.error(e))
    },
    [currentHosts, hostsData, isTray, lang],
  )

  useOnBroadcast(
    events.hosts_content_changed_batch,
    (hostsIds: string[]) => {
      applyChangedRemoteHostsToSystem(Array.isArray(hostsIds) ? hostsIds : []).catch((e) =>
        console.error(e),
      )
    },
    [currentHosts, hostsData, isTray, lang],
  )

  useOnBroadcast(events.show_source, async (params: IFindShowSourceParam) => {
    agent.broadcast(events.select_hosts, params.item_id)
  })

  return (
    <div className={styles.root}>
      {/*<SystemHostsItem/>*/}
      <Tree
        data={visibleList}
        selectedIds={selectedIds}
        onChange={(list) => {
          // 搜索过滤期间列表只用于查看/选中：忽略折叠、拖拽等变更，
          // 避免把过滤后的子集写回真实列表。
          if (searchKeyword) return
          setShowList(list)
          const newUserList = list.filter((i) => !i.is_sys)

          const enabledIdSeq = (l: IHostsListObject[]) =>
            flatten(l)
              .filter((i) => i.on)
              .map((i) => i.id)
              .join('\n')

          if (
            enabledIdSeq(hostsData.list) !== enabledIdSeq(newUserList) &&
            configs?.write_mode
          ) {
            writeHostsToSystem(newUserList).catch((e) => console.error(e))
          } else {
            setList(newUserList).catch((e) => console.error(e))
          }
        }}
        onSelect={(ids: string[]) => {
          if (isTray) return
          setSelectedIds(ids)
        }}
        nodeRender={(data) => (
          <ListItem key={data.id} data={data} isTray={isTray} selectedIds={selectedIds} />
        )}
        collapseArrow={
          <div
            style={{
              width: '20px',
              height: '20px',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <BiChevronRight />
          </div>
        }
        nodeAttr={(item) => {
          return {
            can_drag: !item.is_sys && !isTray,
            can_drop_before: !item.is_sys,
            can_drop_in: item.type === 'folder',
            can_drop_after: !item.is_sys,
          }
        }}
        draggingNodeRender={(data) => {
          return (
            <div className={clsx(styles.for_drag)}>
              <span className={clsx(styles.icon, data.type === 'folder' && styles.folder)}>
                <ItemIcon
                  type={data.is_sys ? 'system' : data.type}
                  isCollapsed={data.is_collapsed}
                />
              </span>
              <span>
                {data.title || lang.untitled}
                {selectedIds.length > 1 ? (
                  <span className={styles.items_count}>
                    {selectedIds.length} {lang.items}
                  </span>
                ) : null}
              </span>
            </div>
          )
        }}
        nodeClassName={styles.node}
        nodeDropInClassName={styles.node_drop_in}
        nodeSelectedClassName={styles.node_selected}
        nodeCollapseArrowClassName={styles.arrow}
        allowedMultipleSelection={true}
      />
    </div>
  )
}

export default List
