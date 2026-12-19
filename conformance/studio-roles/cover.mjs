// Exercise Studio's dataset image source with the same JPEG as the pinned drop test.
import {createHash} from 'node:crypto'
import {readFile} from 'node:fs/promises'
import {fromStudio} from './playwright.config.mjs'

const {expect} = fromStudio('@playwright/test')
const field = (page) => page.getByTestId('image-input')

async function draftCover(client, id) {
  return (await client.getDocument(`drafts.${id}`)).coverImage?.asset?._ref
}

async function visibleCover(page, cover) {
  const image = field(page).getByTestId('hotspot-image-input')
  await field(page).scrollIntoViewIfNeeded()
  await expect(image).toBeVisible()
  await expect(image).toHaveAttribute('src', new RegExp(cover.sha1hash))
  await expect.poll(() => image.evaluate((img) => img.naturalWidth)).toBeGreaterThan(0)
}

export async function uploadCover(page, client, id) {
  const path = fromStudio.resolve('./resources/capybara.jpg')
  const bytes = await readFile(path)
  await field(page).getByTestId('file-input-upload-button-0').click()
  const [picker] = await Promise.all([
    page.waitForEvent('filechooser'),
    page.locator('[data-asset-source-name="sanity-default"]').click(),
  ])
  const [response] = await Promise.all([
    page.waitForResponse((response) =>
      response.request().method() === 'POST' && new URL(response.url()).pathname.includes('/assets/images/')
    ),
    picker.setFiles(path),
  ])
  expect(response.ok()).toBe(true)
  // Read the committed asset through the client. A successful upload alone
  // does not prove Studio attached it to the draft.
  const hash = createHash('sha1').update(bytes).digest('hex')
  await expect.poll(() => draftCover(client, id)).toMatch(new RegExp(`^image-${hash}-`))
  const document = await client.getDocument(await draftCover(client, id))
  expect(document).toMatchObject({
    _type: 'sanity.imageAsset',
    size: bytes.length,
    sha1hash: hash,
  })
  expect((await client.getDocument(id)).coverImage).toBeUndefined()
  await visibleCover(page, document)
  return document
}

async function clearAction(page, cover) {
  await visibleCover(page, cover)
  await field(page).hover()
  const options = field(page).getByTestId('options-menu-button')
  await options.click()
  // Studio hides the menu when its button scrolls out of view. Once the
  // menu mounts, bring the button back into view if the form has shifted.
  const clear = page.getByTestId('file-input-clear')
  await clear.waitFor({state: 'attached'})
  await options.scrollIntoViewIfNeeded()
  await expect(clear).toBeVisible()
  return clear
}

export async function readOnlyCover(page, cover) {
  const clear = await clearAction(page, cover)
  await expect(clear).toBeDisabled()
  await page.keyboard.press('Escape')
}

export async function reuseCover(page, client, id, cover) {
  const clear = await clearAction(page, cover)
  await expect(clear).toBeEnabled()
  await clear.click()
  await expect.poll(() => draftCover(client, id)).toBeUndefined()
  await field(page).getByTestId('image-object-input-multi-browse-button').click()
  await page.getByTestId('image-object-input-browse-button-sanity-default').click()
  await page.locator(`img[data-id="${cover._id}"]`).click()
  await expect.poll(() => draftCover(client, id)).toBe(cover._id)
  await visibleCover(page, cover)
}
