# Administrator permissions

The [upstream roles reference](https://www.sanity.io/docs/roles-reference)
lists these project administrator grants. The policy test compares the resources
implemented by Liberty against this table. A listed resource alone does not
imply support for its API.

| Permission | Actions |
|---|---|
| `sanity.project` | read, update, delete, deployStudio, createSession |
| `sanity.project.members` | invite, update, read, delete |
| `sanity.project.roles` | create, read, update, delete |
| `sanity.project.datasets` | create, read, update, delete |
| `sanity.project.tags` | create, read, update, delete |
| `sanity.project.tokens` | create, read, delete |
| `sanity.project.cors` | create, read, delete |
| `sanity.project.webhooks` | create, read, update, delete |
| `sanity.project.graphql` | manage |
| `sanity.project.usage` | read |
| `sanity.project.notification-settings` | read, update |
| `sanity.project.blueprints` | deploy, read |
| `sanity.all-documents` | mode (`{"mode": "publish", "history": true}`) |

Organization administrator: `sanity.organization` read, update, delete, billing; `sanity.organization.projects`
read, attach, detach; `sanity.organization.members` read, delete, update, invite; `sanity.organization.roles`
create, read, update, delete; `sanity.organization.tokens` read, create, delete; `sanity.project.members` read,
delete, update, invite; `sanity.project` read, deployStudio (plus media library, SDK apps, dashboards, views,
sessions and legal, all out of scope). The reference gives `appliesToUsers: true, appliesToRobots: false` for both
administrator roles.
