import {getCliClient} from 'sanity/cli'

const datasetFlagIndex = process.argv.indexOf('--dataset')
const dataset = datasetFlagIndex >= 0 ? process.argv[datasetFlagIndex + 1] : undefined
if (!dataset) {
  throw new Error('missing required --dataset argument')
}

const client = getCliClient({apiVersion: '2025-02-19'}).withConfig({dataset})
const before = await client.fetch('*[_id == $id][0]{_id, title}', {id: 'exec-doc-1'})
if (!before) {
  throw new Error('exec-doc-1 not found before mutation')
}

await client
  .patch('exec-doc-1')
  .set({title: 'Updated via getCliClient', touchedByExec: true})
  .commit()

const after = await client.fetch('*[_id == $id][0]{_id, title, touchedByExec}', {id: 'exec-doc-1'})
console.log(JSON.stringify({beforeTitle: before.title, updatedTitle: after?.title ?? null}))
