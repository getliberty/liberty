// The pinned client's collaboration namespace over real, independent sessions.
import {fromStudio} from './playwright.config.mjs'

const {expect} = fromStudio('@playwright/test')
const message = (text) => [{_type: 'block', children: [{_type: 'span', text}]}]

export async function discussBook(author, reader, book) {
  const {projectId} = author.config()
  const {organizationId} = await author.projects.getById(projectId)
  expect(organizationId).toBeTruthy()
  const comments = (client) => client.withConfig({
    apiVersion: '2026-07-18', collaboration: {organizationId},
  }).collaboration.comments
  const writer = comments(author)
  const viewer = comments(reader)
  const thread = await writer.create({
    target: {documentId: book._id, documentType: book._type, path: 'title'},
    message: message('Keep this title?'),
  })
  const ref = viewer.getTargetDocumentRef(book._id)
  expect(thread.target.document._ref).toBe(ref)
  const reply = await viewer.create({
    parentCommentId: thread._id,
    message: message('Yes, looks good'),
  })
  expect(reply.threadId).toBe(thread.threadId)
  expect(reply.target.document._ref).toBe(ref)
  const reacted = await writer.addReaction(reply._id, ':+1:')
  expect(reacted.reactions).toHaveLength(1)
  await writer.update(thread._id, {status: 'resolved'})
  const read = () => viewer.fetch(
    '*[threadId == $threadId]{_id, status}', {threadId: thread.threadId},
  )
  const resolved = await read()
  expect(resolved).toHaveLength(2)
  expect(resolved).toEqual(expect.arrayContaining([thread, reply].map(({_id}) => ({
    _id, status: 'resolved',
  }))))
  const removed = await writer.delete(thread._id)
  expect(removed.results).toHaveLength(2)
  expect(await read()).toEqual([])
}
