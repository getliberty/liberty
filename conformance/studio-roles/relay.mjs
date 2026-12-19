// Opaque loopback TCP forwarding for one Chromium peer. The existing TLS
// proxy still terminates every connection, including every reconnect.
import {once} from 'node:events'
import {createConnection, createServer} from 'node:net'
import {fromStudio, launchViaRelay, proxyPort} from './playwright.config.mjs'

const {expect} = fromStudio('@playwright/test')
const host = '127.0.0.1'

function relayServer() {
  let offline = false
  const connections = new Set()
  const failures = []
  function closed(error) {
    // Closing a browser or interrupting an active write can reset its peer.
    if (!['ECONNRESET', 'EPIPE'].includes(error.code)) failures.push(error)
  }
  const server = createServer((client) => {
    client.on('error', closed)
    if (offline) {
      client.destroy()
      return
    }
    const proxy = createConnection({host, port: proxyPort})
    proxy.on('error', closed)
    function close() {
      connections.delete(close)
      client.destroy()
      proxy.destroy()
    }
    connections.add(close)
    proxy.once('close', close)
    client.once('close', close)
    client.pipe(proxy).pipe(client)
  })
  return {
    server,
    disconnect() {
      if (!connections.size) throw new Error('Editor has no active transport to disconnect')
      offline = true
      for (const close of connections) close()
    },
    connect() { offline = false },
    async stop() {
      const stopped = once(server, 'close')
      server.close()
      for (const close of connections) close()
      await stopped
      if (failures.length) throw new AggregateError(failures, 'Editor relay failed')
    },
  }
}

export async function withRelay(run) {
  const relay = relayServer()
  relay.server.listen(0, host)
  await once(relay.server, 'listening')
  try {
    const browser = await launchViaRelay(relay.server.address().port)
    try {
      await run(browser, relay)
    } finally {
      await browser.close()
    }
  } finally {
    await relay.stop()
  }
}

// Keep the same form mounted throughout a real connection loss. Confirm a
// missed revision and a subsequent live edit, then verify the reverse direction.
export async function recoverStream(relay, admin, editor, draft, publicationYear, before) {
  const missed = 'Revised during disconnect'
  const live = 'Revised after recovery'
  const navigation = () => editor.title.evaluate(node => node.ownerDocument.defaultView.performance.timeOrigin)
  const initial = await navigation()
  relay.disconnect()
  try {
    await admin.title.fill(missed)
    await expect.poll(draft).toMatchObject({title: missed, publicationYear})
    await expect(editor.title).toHaveValue(before)
  } finally {
    relay.connect()
  }
  await expect(editor.title).toHaveValue(missed)
  await admin.title.fill(live)
  await expect(editor.title).toHaveValue(live)
  await editor.title.fill('Edited after recovery')
  await expect(admin.title).toHaveValue('Edited after recovery')
  expect(await navigation()).toBe(initial)
}
