import { expect, gotoApp, test } from './support/test'

test.describe('list search', () => {
  test('top bar button opens an inline filter and narrows the list by title', async ({ page }) => {
    await gotoApp(page)

    const list = page.getByTestId('left-panel')
    await expect(list.getByText('Remote Blocklist').first()).toBeVisible()

    await page.getByTestId('list-search-button').click()

    const input = page.getByPlaceholder('Search')
    await expect(input).toBeVisible()
    await expect(input).toBeFocused()

    await input.fill('API')
    await expect(list.getByText('API Override').first()).toBeVisible()
    await expect(list.getByText('Remote Blocklist')).toHaveCount(0)

    // Escape clears the filter and restores the full list.
    await input.press('Escape')
    await expect(list.getByText('Remote Blocklist').first()).toBeVisible()
    await expect(page.getByTestId('list-search-button')).toBeVisible()
  })

  test('filter matches folder children and keeps the folder visible', async ({ page }) => {
    await gotoApp(page)
    await page.getByTestId('list-search-button').click()
    const input = page.getByPlaceholder('Search')
    await input.fill('Work')

    const list = page.getByTestId('left-panel')
    // The folder/group containing the match stays visible; unrelated entries hide.
    await expect(list.getByText('Work Stack').first()).toBeVisible()
    await expect(list.getByText('Remote Blocklist')).toHaveCount(0)
  })
})
