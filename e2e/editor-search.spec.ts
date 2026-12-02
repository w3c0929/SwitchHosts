import { expect, gotoApp, selectAllModifier, test } from './support/test'

test.describe('editor search', () => {
  test('Ctrl+F searches the whole document, including off-screen lines', async ({ page }) => {
    await gotoApp(page)
    await page.locator('[data-id="local-dev"]').click()

    const editor = page.locator('.cm-content')
    await expect(editor).toContainText('dev.local')

    await editor.click()
    // Build a document taller than the viewport; only the visible lines
    // exist in the DOM (CodeMirror virtualizes the rest).
    const lines = Array.from(
      { length: 160 },
      (_, i) => `10.0.${Math.floor(i / 250)}.${i % 250} filler-${i}.local`,
    )
    lines.push('10.9.9.9 needle-target.local')
    await page.keyboard.press(`${selectAllModifier}+A`)
    await page.keyboard.insertText(`${lines.join('\n')}\n`)
    await page.keyboard.press(`${selectAllModifier}+Home`)

    await page.keyboard.press(`${selectAllModifier}+f`)
    const panel = page.locator('.cm-panel.cm-search')
    await expect(panel).toBeVisible()

    const searchInput = panel.locator('input[name="search"]')
    // The panel commits on keyup/change, so type instead of fill().
    await searchInput.pressSequentially('needle-target')
    await searchInput.press('Enter')

    // Finding the match at the end of the document scrolls the editor,
    // proving the search ran over the document state instead of the
    // rendered viewport.
    await expect
      .poll(async () =>
        editor.evaluate((el) => {
          const scroller = el.closest('.cm-scroller')
          return scroller instanceof HTMLElement ? scroller.scrollTop : 0
        }),
      )
      .toBeGreaterThan(0)

    await expect(page.locator('.cm-searchMatch').first()).toBeVisible()
  })

  test('Ctrl+F works on read-only entries without focusing the editor', async ({ page }) => {
    await gotoApp(page)
    await page.locator('[data-id="remote-blocklist"]').click()

    const editor = page.locator('.cm-content')
    await expect(editor).toContainText('ads.example.test')

    // Leave focus on the tree entry; the read-only editor itself cannot
    // take keyboard focus, so the shortcut is handled page-wide.
    await page.keyboard.press(`${selectAllModifier}+f`)
    const panel = page.locator('.cm-panel.cm-search')
    await expect(panel).toBeVisible()
    // Read-only editors omit the replace row entirely.
    await expect(panel.locator('input[name="replace"]')).toHaveCount(0)

    const searchInput = panel.locator('input[name="search"]')
    await searchInput.pressSequentially('ads.example.test')
    await searchInput.press('Enter')
    await expect(page.locator('.cm-searchMatch').first()).toBeVisible()
  })

  test('Ctrl+F searches the rendered Markdown preview', async ({ page }) => {
    await page.getByLabel('Add').click()
    const drawer = page.getByRole('dialog')
    await drawer.getByLabel('Hosts Title', { exact: true }).fill('search-me.md')
    await drawer.getByRole('button', { name: 'OK' }).click()

    const row = page.locator('[data-id]').filter({ hasText: 'search-me.md' })
    await expect(row).toBeVisible()
    await row.click()

    await page.getByTestId('md-view-toggle').getByText('Edit', { exact: true }).click()
    const editor = page.locator('.cm-content')
    await editor.click()
    await page.keyboard.type('# Title')
    await page.keyboard.press('Enter')
    await page.keyboard.type('a paragraph with target-word inside')
    await page.getByTestId('md-view-toggle').getByText('Preview', { exact: true }).click()
    await expect(page.getByTestId('markdown-preview')).toContainText('target-word')

    await page.keyboard.press(`${selectAllModifier}+f`)
    const bar = page.getByTestId('dom-find-bar')
    await expect(bar).toBeVisible()
    // 与编辑器搜索面板一致：三个查找选项齐全。
    await expect(bar.getByText('match case')).toBeVisible()
    await expect(bar.getByText('regexp')).toBeVisible()
    await expect(bar.getByText('by word')).toBeVisible()

    await bar.locator('input:not([type="checkbox"])').pressSequentially('target-word')

    await expect
      .poll(async () =>
        page.evaluate(() => {
          const highlights = (
            CSS as unknown as { highlights?: Map<string, { size: number }> }
          ).highlights
          return highlights?.get('swh-find-all')?.size ?? 0
        }),
      )
      .toBeGreaterThan(0)
  })
})
