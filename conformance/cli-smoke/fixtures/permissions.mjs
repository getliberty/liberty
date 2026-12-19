// Use the same request and grant predicate as the pinned interactive project
// prompt. An explicit --project would otherwise bypass both in CI.
import {getCliClient} from 'sanity/cli'
import {cli} from './cli.mjs'

const {getUserGrants, GRANTS_API_VERSION} = await import(new URL('dist/services/grants.js', cli))
const {getProjectsWithPermissions} = await import(new URL('dist/util/checkProjectPermissions.js', cli))
const grants = await getUserGrants()
const allowed = getProjectsWithPermissions(grants, [
  {permission: 'sanity.project', grant: 'read'},
  {permission: 'sanity.project.members', grant: 'invite'},
])
const {projectId} = getCliClient({apiVersion: GRANTS_API_VERSION}).config()
console.log(JSON.stringify({projects: allowed.size, selected: allowed.has(projectId)}))
