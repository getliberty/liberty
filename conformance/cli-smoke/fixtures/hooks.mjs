// Create a webhook through the webhooks API, as the hosted manage UI does
// (`sanity hooks create` only opens a browser). Uses the CLI's own API
// version and the global host, as its `hooks` services do. The URL is a
// public address literal, so no DNS lookup is needed. Prints what the
// create answered, the secret reduced to whether it was echoed once.
import {getCliClient} from 'sanity/cli'
import {cli} from './cli.mjs'

const {HOOK_API_VERSION} = await import(new URL('dist/actions/hook/constants.js', cli))
const client = getCliClient({apiVersion: HOOK_API_VERSION}).withConfig({useProjectHostname: false})
const {projectId} = client.config()
const hook = await client.request({
  uri: `/hooks/projects/${projectId}`,
  method: 'POST',
  body: {
    type: 'document',
    name: 'smoke-hook',
    description: 'CLI smoke',
    dataset: '*',
    url: 'https://93.184.215.14/liberty-smoke',
    apiVersion: 'v2021-03-25',
    rule: {on: ['create', 'update', 'delete'], filter: '_type == "smoke"'},
    secret: null,
  },
})
const {name, dataset, httpMethod, rule, secret} = hook
console.log(JSON.stringify({name, dataset, httpMethod, rule, signed: secret !== null}))
