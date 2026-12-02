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
    // 动态计数：当前 / 总数。
    await expect(panel.locator('.cm-search-count')).toHaveText('1/1')
  })

  test('switching entries keeps the search panel and query', async ({ page }) => {
    await gotoApp(page)
    await page.locator('[data-id="local-dev"]').click()
    const editor = page.locator('.cm-content')
    await expect(editor).toContainText('dev.local')

    await editor.click()
    await page.keyboard.press(`${selectAllModifier}+A`)
    await page.keyboard.insertText('10.0.0.1 dev.local\n10.9.9.9 needle-target.local\n')
    // Wait for the debounced save so the content survives the entry switch.
    await page.waitForTimeout(1400)

    await page.keyboard.press(`${selectAllModifier}+f`)
    const panel = page.locator('.cm-panel.cm-search')
    const searchInput = panel.locator('input[name="search"]')
    await searchInput.pressSequentially('needle-target')
    await expect(panel.locator('.cm-search-count')).toHaveText('1/1')

    // Switching to another entry must not close the panel: the query
    // carries over and searches the new document.
    await page.locator('[data-id="remote-blocklist"]').click()
    await expect(page.locator('.cm-content')).toContainText('ads.example.test')
    await expect(panel).toBeVisible()
    await expect(searchInput).toHaveValue('needle-target')
    await expect(panel.locator('.cm-search-count')).toHaveText('0/0')

    // Switching back re-runs the same query against the first entry.
    await page.locator('[data-id="local-dev"]').click()
    await expect(page.locator('.cm-content')).toContainText('needle-target')
    await expect(panel).toBeVisible()
    await expect(panel.locator('.cm-search-count')).toHaveText('1/1')
  })

  test('top bar search button opens the same find UI as Ctrl+F', async ({ page }) => {
    await gotoApp(page)
    await page.locator('[data-id="local-dev"]').click()
    await expect(page.locator('.cm-content')).toContainText('dev.local')

    await page.getByRole('button', { name: 'Find', exact: true }).click()
    await expect(page.locator('.cm-panel.cm-search')).toBeVisible()
  })

  test('search history is shared and offered in the editor panel', async ({ page }) => {
    await gotoApp(page)
    await page.locator('[data-id="local-dev"]').click()
    const editor = page.locator('.cm-content')
    await expect(editor).toContainText('dev.local')

    await editor.click()
    await page.keyboard.press(`${selectAllModifier}+f`)
    const panel = page.locator('.cm-panel.cm-search')
    const input = panel.locator('input[name="search"]')
    // Native WebView2 form autofill ("保存的信息") is disabled.
    await expect(input).toHaveAttribute('autocomplete', 'off')
    await input.pressSequentially('dev.local')
    await input.press('Enter')

    // Close and reopen: the previous query is remembered and offered.
    await input.press('Escape')
    await expect(panel).toHaveCount(0)
    await page.keyboard.press(`${selectAllModifier}+f`)
    await expect(panel).toBeVisible()

    // The field already holds the last query; clearing it reveals the history
    // (an entry identical to the current input is not repeated in the list).
    await input.fill('')
    const history = panel.locator('.cm-search-history')
    await expect(history).toBeVisible()
    await expect(history.getByText('dev.local')).toBeVisible()

    // Picking a history item fills the field and runs the search.
    await history.getByText('dev.local').click()
    await expect(input).toHaveValue('dev.local')
    await expect(panel.locator('.cm-search-count')).toHaveText('1/2')

    // Each history row has a delete button; removing the only entry hides the list.
    await input.click()
    await expect(history).toBeVisible()
    await history.locator('.cm-search-history-delete').first().click()
    await expect(history).not.toBeVisible()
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

    // 动态计数：当前 / 总数。
    await expect(bar.getByText('1/1')).toBeVisible()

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

  test('page find skips the file list', async ({ page }) => {
    await gotoApp(page)
    await page.getByLabel('Add').click()
    const drawer = page.getByRole('dialog')
    await drawer.getByLabel('Hosts Title', { exact: true }).fill('list-skip.md')
    await drawer.getByRole('button', { name: 'OK' }).click()
    await page.locator('[data-id]').filter({ hasText: 'list-skip.md' }).click()
    await expect(page.getByTestId('markdown-preview')).toBeVisible()

    await page.keyboard.press(`${selectAllModifier}+f`)
    const bar = page.getByTestId('dom-find-bar')
    await expect(bar).toBeVisible()

    // A title that only exists in the left file list must not match:
    // list titles are searched through the app's own list search.
    await bar.locator('input:not([type="checkbox"])').pressSequentially('Remote Blocklist')
    await expect(bar.getByText('0/0')).toBeVisible()
  })

  test('find state migrates between source editor and preview', async ({ page }) => {
    await gotoApp(page)
    await page.getByLabel('Add').click()
    const drawer = page.getByRole('dialog')
    await drawer.getByLabel('Hosts Title', { exact: true }).fill('switch-view.md')
    await drawer.getByRole('button', { name: 'OK' }).click()
    await page.locator('[data-id]').filter({ hasText: 'switch-view.md' }).click()

    await page.getByTestId('md-view-toggle').getByText('Edit', { exact: true }).click()
    const editor = page.locator('.cm-content')
    await editor.click()
    await page.keyboard.type('# Title')
    await page.keyboard.press('Enter')
    await page.keyboard.type('a paragraph with target-word inside')

    await page.keyboard.press(`${selectAllModifier}+f`)
    const panel = page.locator('.cm-panel.cm-search')
    const searchInput = panel.locator('input[name="search"]')
    await searchInput.pressSequentially('target-word')
    await expect(panel.locator('.cm-search-count')).toHaveText('1/1')

    // Switch to preview: the page find bar takes over with the same query.
    await page.getByTestId('md-view-toggle').getByText('Preview', { exact: true }).click()
    const bar = page.getByTestId('dom-find-bar')
    await expect(bar).toBeVisible()
    await expect(bar.locator('input:not([type="checkbox"])')).toHaveValue('target-word')
    await expect(bar.getByText('1/1')).toBeVisible()

    // Back to source: the editor panel takes over again, query preserved.
    await page.getByTestId('md-view-toggle').getByText('Edit', { exact: true }).click()
    await expect(page.locator('.cm-panel.cm-search')).toBeVisible()
    await expect(page.locator('.cm-panel.cm-search input[name="search"]')).toHaveValue(
      'target-word',
    )
  })

  test('switching markdown files keeps the page find bar and re-searches', async ({ page }) => {
    await gotoApp(page)

    await page.getByLabel('Add').click()
    let drawer = page.getByRole('dialog')
    await drawer.getByLabel('Hosts Title', { exact: true }).fill('first.md')
    await drawer.getByRole('button', { name: 'OK' }).click()
    await page.locator('[data-id]').filter({ hasText: 'first.md' }).click()

    await page.getByTestId('md-view-toggle').getByText('Edit', { exact: true }).click()
    const editor = page.locator('.cm-content')
    await editor.click()
    await page.keyboard.type('# First')
    await page.keyboard.press('Enter')
    await page.keyboard.type('target-word here')
    await page.getByTestId('md-view-toggle').getByText('Preview', { exact: true }).click()

    await page.keyboard.press(`${selectAllModifier}+f`)
    const bar = page.getByTestId('dom-find-bar')
    await expect(bar).toBeVisible()
    await bar.locator('input:not([type="checkbox"])').pressSequentially('target-word')
    await expect(bar.getByText('1/1')).toBeVisible()

    // Create and switch to a second Markdown file with two matches.
    await page.getByLabel('Add').click()
    drawer = page.getByRole('dialog')
    await drawer.getByLabel('Hosts Title', { exact: true }).fill('second.md')
    await drawer.getByRole('button', { name: 'OK' }).click()
    await page.locator('[data-id]').filter({ hasText: 'second.md' }).click()

    await page.getByTestId('md-view-toggle').getByText('Edit', { exact: true }).click()
    await page.locator('.cm-content').click()
    await page.keyboard.type('target-word and target-word')
    await page.getByTestId('md-view-toggle').getByText('Preview', { exact: true }).click()

    // The find bar stays open and re-searches the new page content.
    await expect(bar).toBeVisible()
    await expect(bar.getByText('1/2')).toBeVisible()
  })
})
