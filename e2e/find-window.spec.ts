import { expect, test } from './support/test'

test.describe('find window layout', () => {
  test('keeps the footer controls on one row at the minimum window size', async ({ page }) => {
    // 查找窗口最小尺寸为 900×640；底部在此宽度下不能换行。
    await page.setViewportSize({ width: 900, height: 640 })
    await page.goto('/#/find')

    const replaceAll = page.getByRole('button', { name: 'Replace All', exact: true })
    const replace = page.getByRole('button', { name: 'Replace', exact: true })
    const next = page.getByLabel('next')
    await expect(replaceAll).toBeVisible()
    await expect(replace).toBeVisible()
    await expect(next).toBeVisible()

    const boxes = await Promise.all(
      [replaceAll, replace, next].map((locator) => locator.boundingBox()),
    )
    const centers = boxes.map((box) => box!.y + box!.height / 2)
    expect(Math.max(...centers) - Math.min(...centers)).toBeLessThanOrEqual(2)

    // 右侧控件完整位于窗口内，没有被挤出可见区域。
    for (const box of boxes) {
      expect(box!.x + box!.width).toBeLessThanOrEqual(900)
      expect(box!.y + box!.height).toBeLessThanOrEqual(640)
    }
  })
})
