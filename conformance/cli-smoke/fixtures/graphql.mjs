// Query the GraphQL API that `sanity graphql deploy` serves for a dataset's
// default tag, as a client would. Prints the answer's status and data; a
// 404 (no API deployed) is an expected answer, any other failure fails.
import assert from 'node:assert/strict'
import {getCliClient} from 'sanity/cli'

const [dataset] = process.argv.slice(2)
assert.ok(dataset, 'expected the dataset the API serves')
const client = getCliClient({apiVersion: '2023-08-01'})
const request = {
  uri: `/graphql/${dataset}/default`,
  method: 'POST',
  body: {query: '{ allArticle(sort: [{_id: ASC}]) { _id title } }'},
}
try {
  const {data} = await client.request(request)
  console.log(JSON.stringify({status: 200, data}))
} catch (error) {
  if (error.statusCode !== 404) throw error
  console.log(JSON.stringify({status: 404}))
}
