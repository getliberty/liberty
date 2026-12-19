// Use the same intercepted Chromium build and runner as upstream. Resolve
// relative web-server paths at the overlay, where the pinned config lives.
import {createRequire} from 'node:module'
import path from 'node:path'
const overlay = process.env.LIBERTY_STUDIO_OVERLAY
export const fromStudio = createRequire(overlay)
const {default: upstream, launchViaRelay, proxyPort} = await import(overlay)
export {launchViaRelay, proxyPort}
const root = path.dirname(overlay)
const report = process.env.LIBERTY_STUDIO_REPORT

// The JSON reporter persists project options. The session belongs only
// to the test fixture, never to the reported project configuration.
export const {storageState, ...use} = upstream.use

export default {
  ...upstream,
  // Session-bearing workflows must not capture forms or network headers.
  use: {...use, trace: 'off', screenshot: 'off', video: 'off'},
  globalSetup: path.resolve(root, upstream.globalSetup),
  webServer: {...upstream.webServer, cwd: path.resolve(root, upstream.webServer.cwd)},
  testDir: import.meta.dirname,
  testMatch: 'role.spec.mjs',
  outputDir: path.join(path.dirname(report), 'results'),
  reporter: [['list'], ['json', {outputFile: report}]],
}
