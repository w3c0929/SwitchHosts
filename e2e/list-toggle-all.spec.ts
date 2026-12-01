import { expect, getMockState, test } from './support/test'

test.describe('list expand / collapse all', () => {
  test('toggles every folder and persists the state', async ({ page }) => {
    const child = page.locator('[data-id="folder-single-alpha"]')
    const toggle = page.getByTestId('toggle-all-folders')
    await expect(toggle).toBeVisible()

    const expandedAtStart = (await child.count()) > 0

    // 第一次点击：把所有文件夹切到相反状态。
    await toggle.click()
    if (expandedAtStart) {
      await expect(child).toHaveCount(0)
      await expect
        .poll(async () => {
          const state = await getMockState(page)
          return state.list.find((item) => item.id === 'folder-single')?.is_collapsed
        })
        .toBe(true)
    } else {
      await expect(child).toBeVisible()
      await expect
        .poll(async () => {
          const state = await getMockState(page)
          return state.list.find((item) => item.id === 'folder-single')?.is_collapsed
        })
        .toBe(false)
    }

    // 第二次点击切回来。
    await toggle.click()
    if (expandedAtStart) {
      await expect(child).toBeVisible()
    } else {
      await expect(child).toHaveCount(0)
    }
  })
})
