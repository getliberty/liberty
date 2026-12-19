// Use the same installed client for the standalone Patch and the writer.
// The client's mutate() recognizes builders by class identity.
import assert from 'node:assert/strict'
import {createRequire} from 'node:module'
import {getCliClient} from 'sanity/cli'
import {cli} from './cli.mjs'

const {createClient, Patch} = createRequire(cli)('@sanity/client')
const [dataset, id] = process.argv.slice(2)
assert.ok(dataset && id, 'expected a dataset and a seeded document id')
const apiVersion = '1'
const {projectId, token} = getCliClient({apiVersion}).config()
assert.ok(token, 'sanity exec must pass its local user token')
const anonymous = createClient({projectId, dataset, apiVersion, useCdn: false})
const client = anonymous.withConfig({token})

// A missing document must still fail, as in the patch-missing-document oracle.
const missing = id + '-absent'
await assert.rejects(client.patch(missing).inc({count: 1}).commit(), (error) => {
  assert.equal(error.statusCode, 404)
  assert.equal(error.details.type, 'mutationError')
  const [item] = error.details.items
  assert.equal(item.error.type, 'documentNotFoundError')
  assert.equal(item.error.id, missing)
  return true
})

const before = await client.getDocument(id)
assert.ok(before)
const keyed = {_key: 'kept', label: 'existing'}
const pending = client
  .patch(id)
  .ifRevisionId(before._rev)
  .set({count: 1, items: [{label: 'new'}, keyed]})
  .commit({autoGenerateArrayKeys: true})
assert.ok(pending instanceof Promise)
const updated = await pending
assert.notEqual(updated._rev, before._rev)
assert.equal(updated._id, id)
assert.equal(updated.count, 1)
const generated = updated.items[0]._key
assert.ok(typeof generated === 'string' && generated.length > 0)
assert.notEqual(generated, keyed._key)
assert.deepEqual(updated.items, [{_key: generated, label: 'new'}, keyed])
assert.deepEqual(await client.getDocument(id), updated)

// Only this commit supplies the token. The base client cannot write.
const edit = () => anonymous.patch(id).inc({count: 2}).set({visited: true})
await assert.rejects(edit().commit(), {statusCode: 401})
const receipt = await edit().commit({token, tag: 'article.visit', returnDocuments: false})
assert.ok(typeof receipt.transactionId === 'string' && receipt.transactionId.length > 0)
assert.equal(receipt.documentId, id)
assert.deepEqual(receipt.results, [{id, operation: 'update'}])

const visit = await client.getDocument(id)
assert.equal(visit._rev, receipt.transactionId)
assert.equal(visit.count, 3)
assert.equal(visit.visited, true)

const documents = await client.mutate(new Patch(id).dec({count: 1}), {returnDocuments: true})
assert.equal(documents.length, 1)
const [final] = documents
assert.notEqual(final._rev, visit._rev)
assert.deepEqual(await client.getDocument(id), final)
assert.deepEqual(final.items, updated.items)
console.log(JSON.stringify({_id: final._id, count: final.count, visited: final.visited}))
