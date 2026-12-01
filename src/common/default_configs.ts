import { LocaleName } from '@common/i18n'
import { FolderModeType } from './data.d'

export type WriteModeType = null | 'overwrite' | 'append'
export type ThemeType = 'light' | 'dark' | 'system'
export type ProtocolType = 'http' | 'https' | 'socks5'
export type DefaultLocaleType = LocaleName | undefined

const configs = {
  // UI
  left_panel_show: true,
  left_panel_width: 270,
  right_panel_show: false,
  right_panel_width: 240,
  use_system_window_frame: false,

  // preferences
  write_mode: 'append' as WriteModeType,
  history_limit: 50,
  // 是否记录系统 hosts 历史版本
  history_enabled: true,
  locale: undefined as DefaultLocaleType,
  theme: 'system' as ThemeType,
  choice_mode: 2 as FolderModeType,
  show_title_on_tray: false,
  launch_at_login: false,
  hide_at_launch: false,
  send_usage_data: false,
  cmd_after_hosts_apply: '',
  remove_duplicate_records: false,
  hide_dock_icon: false,
  use_proxy: false,
  proxy_protocol: 'http' as ProtocolType,
  proxy_host: '',
  proxy_port: 0,
  refresh_remote_hosts_on_startup: false,
  http_api_on: false,
  http_api_only_local: true,
  http_api_port: 50761,
  tray_mini_window: true,
  multi_chose_folder_switch_all: false,
  auto_check_update: true,
  lightweight_mode: false,
  quit_on_close: false,
  // 点击左侧方案列表项时是否自动滚动到该项（默认关闭 = 不滚动）
  list_scroll_on_click: false,
  // 预编分屏：编辑区是否在左侧（默认关闭 = 左预览 / 右编辑）
  md_split_edit_left: false,
  // 预编分屏：编辑区与预览区是否同步滚动（默认开启）
  md_split_sync_scroll: true,
  // Markdown 条目的查看模式（预览 / 预编分屏 / 编辑），记住上次选择
  md_view_mode: 'preview' as 'preview' | 'preview-edit' | 'source',

  // find window — sticky search options across reopens and restarts
  find_is_regexp: false,
  find_is_ignore_case: false,
  find_result_column_widths: [] as number[],

  // other
  env: 'PROD' as 'PROD' | 'DEV',

  // global webhooks — shared across all schemes
  // key = channel name (wecom / dingtalk / other), value = URL list
  notify_webhooks: {} as Record<string, string[]>,
  // dingtalk signing secrets, indexed parallel to the dingtalk webhook list
  notify_webhook_secrets: {} as Record<string, string[]>,
}

export type ConfigsType = typeof configs

export default configs
