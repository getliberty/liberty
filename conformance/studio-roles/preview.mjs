// The same private book, as seen by a frontend before publication. Keep the
// default perspective implicit on each side of the API version boundary.
import {fromStudio} from './playwright.config.mjs'

const {expect} = fromStudio('@playwright/test')
const {getDraftId, resolveEditInfo} = fromStudio('@sanity/client/csm')

export async function previewDraft(reader, anonymous, book, edited, cover) {
  const legacy = reader.withConfig({apiVersion: '2025-02-18'})
  const current = reader.withConfig({apiVersion: '2025-02-19'})
  const draft = getDraftId(book._id)
  const ids = {ids: [book._id, draft]}
  const inventory = '*[_id in $ids] | order(_id asc){_id, title}'
  const raw = await current.fetch(inventory, ids, {perspective: 'raw'})
  const published = [{_id: book._id, title: book.title}]
  expect(raw).toHaveLength(2)
  expect(raw).toEqual(expect.arrayContaining([...published, {_id: draft, title: edited}]))
  expect(await legacy.fetch(inventory, ids)).toEqual(raw)
  expect(await current.fetch(inventory, ids)).toEqual(published)
  expect(await current.fetch(inventory, ids, {perspective: 'published'})).toEqual(published)

  const preview = '*[_id == $id][0]{_id, _originalId, title, "coverHash": coverImage.asset->sha1hash}'
  const params = {id: book._id}
  const options = {perspective: 'drafts', filterResponse: false, resultSourceMap: 'withKeyArraySelector'}
  const {result, resultSourceMap} = await current.fetch(preview, params, options)
  expect(result).toEqual({_id: book._id, _originalId: draft, title: edited, coverHash: cover.sha1hash})

  // Editing the projected alias must lead to the referenced asset's field.
  const source = (key) => resolveEditInfo({resultSourceMap, resultPath: [key], studioUrl: '/'})
  expect(source('title')).toMatchObject({id: draft, path: ['title']})
  expect(source('coverHash')).toMatchObject({id: cover._id, type: cover._type, path: ['sha1hash']})

  const hidden = await anonymous.withConfig({apiVersion: current.config().apiVersion}).fetch(preview, params, options)
  expect(hidden.result).toBeNull()
  expect(hidden.resultSourceMap).toEqual({documents: [], paths: [], mappings: {}})
}
