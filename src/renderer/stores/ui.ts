import { atom } from 'jotai'

export type LeftPanelView = 'list' | 'trashcan'

export const leftPanelViewAtom = atom<LeftPanelView>('list')

/// Markdown 大纲是否展开。仅本次运行有效：每次启动默认关闭。
export const mdOutlineShowAtom = atom(false)
