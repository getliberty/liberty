// Both clients come from the pinned Studio install inside the interception harness.
import {uploadCover, reuseCover, readOnlyCover} from './cover.mjs'
import {discussBook} from './comments.mjs'
import {recoverStream, withRelay} from './relay.mjs'
import {signIn} from './login.mjs'
import {publishAndRefetch, resumeBook} from './streams.mjs'
import {previewDraft} from './preview.mjs'
import {fromStudio, storageState} from './playwright.config.mjs'

const {test, expect} = fromStudio('@playwright/test')
const {createClient} = fromStudio('@sanity/client')
const role = process.env.LIBERTY_STUDIO_ROLE

// The Viewer and Contributor sign in through the stock provider picker.
const anonymous = {cookies: [], origins: []}
test.use({storageState: ['editor', 'developer', 'administrator'].includes(role) ? storageState : anonymous})

function client(token) {
  return createClient({
    projectId: process.env.SANITY_E2E_PROJECT_ID,
    dataset: process.env.SANITY_E2E_DATASET,
    token,
    apiVersion: '2021-08-31',
    useCdn: false,
  })
}

// Studio opens a draft in preference to its published sibling. Start from
// a published-only book without a cover so the Contributor creates both.
async function publishedBook(reader) {
  const books = await reader.fetch(
    '*[_type == "book"] | order(_id asc){_id,title,"hasCover": defined(coverImage)}', {}, {perspective: 'raw'},
  )
  const ids = new Set(books.map(({_id}) => _id))
  const book = books.find(({_id, hasCover}) =>
    !hasCover && !_id.includes('.') && !ids.has(`drafts.${_id}`)
  )
  expect(book?.title).toBeTruthy()
  expect(await client().getDocument(book._id)).toBeUndefined()
  return book
}

async function openBook(page, baseURL, book, expectedRole) {
  const [identity] = await Promise.all([
    page.waitForResponse((response) =>
      response.request().method() === 'GET' && new URL(response.url()).pathname.endsWith('/users/me')
    ),
    page.goto(`${baseURL}/content/book;${book._id}`),
  ])
  expect(identity.ok()).toBe(true)
  const {id, roles} = await identity.json()
  expect(roles.map(({name}) => name)).toEqual([expectedRole])
  const title = page.getByTestId('field-title').getByTestId('string-input')
  const publish = page.getByTestId('action-publish')
  await expect(title).toBeVisible()
  await expect(title).toHaveValue(book.title)
  return {id, title, publish}
}

async function contributorDraft(page, baseURL, book, contributor) {
  const {id, title, publish} = await openBook(page, baseURL, book, 'contributor')
  await expect(title).toBeEditable()
  const edited = `${book.title} draft`
  await title.fill(edited)
  await expect.poll(async () => (await contributor.getDocument(`drafts.${book._id}`))?.title).toBe(edited)
  await expect(publish).toBeVisible()
  await expect(publish).toBeDisabled()
  expect((await contributor.getDocument(book._id)).title).toBe(book.title)
  return {id, edited, title}
}

// A callback tab can still have /users/me requests in flight. Isolate the
// next navigation so openBook can only observe the new workspace's identity.
async function freshTab(page) {
  const context = page.context()
  await page.close()
  return context.newPage()
}

// The Contributor may discard a draft but cannot delete its published sibling.
async function discardAndReopen(login, baseURL, book, member) {
  const identity = await signIn(login, baseURL, 'oidc')
  const page = await freshTab(login)
  const original = await member.getDocument(book._id)
  expect(original._rev).toBeTruthy()
  const draft = await contributorDraft(page, baseURL, book, member)
  expect(draft.id).toBe(identity)

  await page.getByTestId('action-menu-button').click()
  const discard = page.getByTestId('action-Discardchanges')
  await expect(discard).toBeEnabled()
  await expect(page.getByTestId('action-Delete')).toBeDisabled()
  await discard.click()
  await page.getByTestId('confirm-button').click()
  await expect(draft.title).toHaveValue(book.title)
  await expect.poll(() => member.getDocument(`drafts.${book._id}`)).toBeUndefined()

  const reopened = await openBook(await freshTab(page), baseURL, book, 'contributor')
  expect(reopened.id).toBe(identity)
  expect(await member.getDocument(book._id)).toEqual(original)
}

async function viewerReads(page, baseURL, book) {
  const {id, title, publish} = await openBook(page, baseURL, book, 'viewer')
  await expect(page.getByTestId('permission-check-banner')).toContainText(
    /Viewer.*permission to edit this document/,
  )
  await expect(page.getByTestId('form-view')).toHaveAttribute('data-read-only', 'true')
  await expect(title).toHaveAttribute('readonly', '')
  await expect(publish).toBeVisible()
  await expect(publish).toBeDisabled()
  return id
}

// A new tab uses the stored session even after the callback page has gone.
async function signedViewer(page, baseURL, book, method) {
  const id = await signIn(page, baseURL, method)
  expect(await viewerReads(await freshTab(page), baseURL, book)).toBe(id)
  return id
}

// Preserve the pinned Studio's storage key and format in an isolated context.
async function peerPage(browser, token) {
  if (!token) throw new Error('Missing Studio peer session')
  const state = structuredClone(storageState)
  const [entry] = state.origins[0].localStorage
  entry.value = JSON.stringify({...JSON.parse(entry.value), token})
  return browser.newPage({storageState: state})
}

async function signOut(page, editor) {
  await page.locator('#user-menu').click()
  const [logout] = await Promise.all([
    // Studio logs out both clients in parallel. The cookie response can
    // arrive before the token request revokes the Editor's session.
    page.waitForResponse((response) =>
      response.request().method() === 'POST' &&
      new URL(response.url()).pathname.endsWith('/auth/logout') &&
      Boolean(response.request().headers().authorization)
    ),
    page.getByText('Sign out', {exact: true}).click(),
  ])
  expect(logout.ok()).toBe(true)
  await expect(editor.request({url: '/users/me'})).rejects.toMatchObject({statusCode: 401})
}

async function reviewAndDelete(page, baseURL, member, reader) {
  const book = await resumeBook(member, reader)
  const {title} = await openBook(page, baseURL, book, 'developer')
  await expect(title).toBeEditable()
  expect((await reader.getDocument(book._id))._rev).toBe(book._rev)
  expect(await client().getDocument(book._id)).toBeUndefined()
  await discussBook(member, reader, book)
  await page.getByTestId('action-menu-button').click()
  await page.getByTestId('action-Delete').click()
  await page.getByTestId('confirm-button').click()
  await expect(page.getByText('The document was successfully deleted')).toBeVisible()
  await expect.poll(() => reader.getDocument(book._id)).toBeUndefined()
}

async function publishDraft(page, browser, baseURL, member, book) {
  const {providers} = await member.request({url: '/auth/providers'})
  expect(new URL(providers[0].url).protocol).toBe('https:')
  const authorToken = process.env.LIBERTY_STUDIO_CONTRIBUTOR_TOKEN
  const viewerToken = process.env.LIBERTY_STUDIO_VIEWER_TOKEN
  const author = await peerPage(browser, authorToken)
  try {
    const contributor = client(authorToken)
    const {id, edited} = await contributorDraft(author, baseURL, book, contributor)
    const cover = await uploadCover(author, contributor, book._id)
    const revision = {...book, title: edited}
    const editor = await openBook(page, baseURL, revision, 'editor')
    expect(editor.id).not.toBe(id)
    // Studio can display the draft before its editing permissions settle.
    // Require a writable form before opening the image menu and again
    // verify publish access once the image has been reattached.
    await expect(editor.title).toBeEditable()
    await expect(editor.publish).toBeEnabled()
    await reuseCover(page, member, book._id, cover)
    await expect(editor.publish).toBeEnabled()
    const reader = client(viewerToken)
    await previewDraft(reader, client(), book, edited, cover)
    await publishAndRefetch(reader, editor.publish, book, edited)
    await expect.poll(() => reader.getDocument(book._id)).toMatchObject({
      title: edited,
      coverImage: {asset: {_ref: cover._id}},
    })
    await expect.poll(() => member.getDocument(`drafts.${book._id}`)).toBeUndefined()
    const viewer = await peerPage(browser, viewerToken)
    try {
      const viewerId = await viewerReads(viewer, baseURL, revision)
      await readOnlyCover(viewer, cover)
      expect(new Set([id, editor.id, viewerId]).size).toBe(3)
      await signOut(page, member)
      expect((await reader.getDocument(book._id)).title).toBe(edited)
      expect(await client().getDocument(book._id)).toBeUndefined()
    } finally {
      await viewer.close()
    }
  } finally {
    await author.close()
  }
}

async function coedit(page, browser, baseURL, member, book, relay) {
  const peer = await peerPage(browser, process.env.LIBERTY_STUDIO_EDITOR_TOKEN)
  try {
    const [admin, editor] = await Promise.all([
      openBook(page, baseURL, book, 'administrator'),
      openBook(peer, baseURL, book, 'editor'),
    ])
    expect(admin.id).not.toBe(editor.id)
    const draft = () => member.getDocument(`drafts.${book._id}`)
    const year = (tab) => tab.getByTestId('field-publicationYear').getByTestId('number-input')
    // Establish a shared draft before racing independent field edits.
    await admin.title.fill('Shared working draft')
    await expect(editor.title).toHaveValue('Shared working draft')
    const original = await draft()
    const publicationYear = original.publicationYear === 2001 ? 2002 : 2001
    const title = 'Joint revision'
    await Promise.all([admin.title.fill(title), year(peer).fill(String(publicationYear))])
    await expect(year(page)).toHaveValue(String(publicationYear))
    await expect(editor.title).toHaveValue(title)
    await expect.poll(draft).toMatchObject({title, publicationYear})

    await recoverStream(relay, admin, editor, draft, publicationYear, title)

    // Unload the Editor workspace, including its subscriptions. Reopen
    // with the same browser session after a missed revision.
    await peer.goto('about:blank')
    const finalTitle = 'Revised while away'
    await admin.title.fill(finalTitle)
    await expect.poll(draft).toMatchObject({title: finalTitle, publicationYear})
    const reopened = await openBook(peer, baseURL, {...book, title: finalTitle}, 'editor')
    expect(reopened.id).toBe(editor.id)
    await expect(year(peer)).toHaveValue(String(publicationYear))
    await expect(reopened.publish).toBeEnabled()
    await reopened.publish.click()
    await expect.poll(() => member.getDocument(book._id)).toMatchObject({
      title: finalTitle, publicationYear,
    })
    await expect.poll(draft).toBeUndefined()
  } finally {
    await peer.close()
  }
}

test(role, async ({page, browser, baseURL}) => {
  const member = client(process.env.SANITY_E2E_SESSION_TOKEN)
  if (role === 'developer') {
    await reviewAndDelete(page, baseURL, member, client(process.env.LIBERTY_STUDIO_VIEWER_TOKEN))
    return
  }
  const book = await publishedBook(member)
  if (role === 'administrator') {
    await withRelay((isolated, relay) => coedit(page, isolated, baseURL, member, book, relay))
    return
  }
  if (role === 'viewer') {
    const viewer = await signedViewer(page, baseURL, book, 'password')
    // A separate browser context cannot inherit the password session.
    const linked = await browser.newContext({storageState: anonymous})
    try {
      expect(await signedViewer(await linked.newPage(), baseURL, book, 'oidc')).toBe(viewer)
    } finally {
      await linked.close()
    }
    expect((await member.getDocument(book._id)).title).toBe(book.title)
    return
  }
  if (role === 'contributor') {
    await discardAndReopen(page, baseURL, book, member)
    return
  }

  expect(role).toBe('editor')
  await publishDraft(page, browser, baseURL, member, book)
})
