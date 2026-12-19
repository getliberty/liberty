// The CLI's list command tolerates a failed alias request. Exercise that
// same service directly so any failure reaches the runner.
import {getCliClient} from 'sanity/cli'
import {cli} from './cli.mjs'

const {listDatasetAliases, DATASET_API_VERSION} = await import(new URL('dist/services/datasets.js', cli))
const {projectId} = getCliClient({apiVersion: DATASET_API_VERSION}).config()
console.log(JSON.stringify(await listDatasetAliases(projectId)))
