import { expect, test } from './support/test'

const paragraphs = (word: string) => `${word} paragraph text. `.repeat(120)

test.describe('markdown outline', () => {
  test('opens on demand, filters headings and jumps in the preview', async ({ page }) => {
    // 新建 Markdown 条目并写入带多级标题的长文档。
    await page.getByLabel('Add').click()
    const drawer = page.getByRole('dialog')
    await drawer.getByLabel('Hosts Title', { exact: true }).fill('outline.md')
    await drawer.getByRole('button', { name: 'OK' }).click()

    await page.locator('[data-id]').filter({ hasText: 'outline.md' }).click()
    await page.getByTestId('md-view-toggle').getByText('Edit', { exact: true }).click()

    const content = [
      '# Alpha',
      paragraphs('alpha'),
      '## Beta',
      paragraphs('beta'),
      '### Gamma',
      paragraphs('gamma'),
      '# Delta',
      paragraphs('delta'),
    ].join('\n\n')
    const editor = page.locator('.cm-content')
    await editor.click()
    await page.keyboard.press('Control+A')
    await page.keyboard.insertText(content)
    await page.waitForTimeout(1400)

    await page.getByTestId('md-view-toggle').getByText('Preview', { exact: true }).click()

    // 默认不显示大纲，点击按钮后才出现。
    const outline = page.getByTestId('md-outline')
    await expect(outline).toHaveCount(0)
    await page.getByTestId('md-outline-toggle').click()
    await expect(outline).toBeVisible()

    for (const heading of ['Alpha', 'Beta', 'Gamma', 'Delta']) {
      await expect(outline.getByRole('button', { name: heading })).toBeVisible()
    }

    // 过滤：命中项与祖先保留，其余隐藏。
    await page.getByTestId('md-outline-filter').fill('beta')
    await expect(outline.getByRole('button', { name: 'Beta' })).toBeVisible()
    await expect(outline.getByRole('button', { name: 'Alpha' })).toBeVisible()
    await expect(outline.getByRole('button', { name: 'Gamma' })).toHaveCount(0)
    await expect(outline.getByRole('button', { name: 'Delta' })).toHaveCount(0)

    await page.getByTestId('md-outline-filter').fill('')

    // 点击 Delta 后预览滚动到该标题附近。
    const preview = page.getByTestId('markdown-preview')
    await outline.getByRole('button', { name: 'Delta' }).click()
    await expect
      .poll(async () =>
        preview.evaluate((el) => {
          const heading = Array.from(el.querySelectorAll('h1')).find(
            (h) => h.textContent === 'Delta',
          )
          if (!heading) return Number.POSITIVE_INFINITY
          return Math.abs(heading.getBoundingClientRect().top - el.getBoundingClientRect().top)
        }),
      )
      .toBeLessThan(80)

    // 非 Markdown 条目不显示大纲开关。
    await page.locator('[data-id="local-api"]').click()
    await expect(page.getByTestId('md-outline-toggle')).toHaveCount(0)
  })
})
