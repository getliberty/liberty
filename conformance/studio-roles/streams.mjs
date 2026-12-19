import {randomUUID} from 'node:crypto'
import {channel} from 'node:diagnostics_channel'
import {fromStudio} from './playwright.config.mjs'

const {expect} = fromStudio('@playwright/test')

// Keep one event per type. Never persist an EventSource error, which may
// contain authenticated request options, in a Playwright failure report.
function observe(events) {
  const seen = new Map()
  let failed = false
  const subscription = events.subscribe({
    next(event) {
      if (!seen.has(event.type)) seen.set(event.type, event)
    },
    error() { failed = true },
    complete() { failed = true },
  })
  return {
    async receive(type) {
      await expect.poll(() => {
        if (failed) throw new Error(`Stream failed waiting for ${type}`)
        return seen.has(type)
      }, {message: `Waiting for ${type}`}).toBe(true)
      return seen.get(type)
    },
    types() { return [...seen.keys()] },
    reset() { seen.clear() },
    close() { subscription.unsubscribe() },
  }
}

// The private Viewer receives the published revision and live invalidation
// on independent connections, in either order. Subscribe before the UI click.
export async function publishAndRefetch(reader, publish, book, edited) {
  const filter = '*[_id == $id]'
  const params = {id: book._id}
  const query = `${filter}[0]{_id, _rev, title}`
  const options = {perspective: 'published'}
  const streams = []
  try {
    const live = observe(reader.live.events({includeDrafts: true}))
    streams.push(live)
    const listen = observe(reader.listen(filter, params, {
      events: ['welcome', 'mutation'], includeResult: true,
    }))
    streams.push(listen)
    const [welcome] = await Promise.all([live.receive('welcome'), listen.receive('welcome')])
    expect(welcome.id).toBeTruthy()
    const before = await reader.fetch(query, params, {...options, filterResponse: false})
    expect(before.result.title).toBe(book.title)
    expect(before.result._rev).toBeTruthy()
    expect(before.syncTags.length).toBeGreaterThan(0)

    // Query tags can cover the entire dataset. Never count invalidations
    // observed while preparing the subscription as evidence of the click.
    for (const stream of streams) stream.reset()
    await publish.click()
    const [event, mutation] = await Promise.all([live.receive('message'), listen.receive('mutation')])
    expect(event.id).toBeTruthy()
    expect(event.id).not.toBe(welcome.id)
    expect(event.tags.some((tag) => before.syncTags.includes(tag))).toBe(true)
    expect(mutation.documentId).toBe(book._id)
    expect(mutation.previousRev).toBe(before.result._rev)
    expect(mutation.resultRev).toBeTruthy()
    expect(mutation.resultRev).not.toBe(mutation.previousRev)
    const published = {_id: book._id, _rev: mutation.resultRev, title: edited}
    expect(mutation.result).toMatchObject(published)
    const after = await reader.fetch(query, params, {...options, lastLiveEventId: event.id})
    expect(after).toEqual(published)
  } finally {
    for (const stream of streams) stream.close()
  }
}

// The pinned Node client sends listen over Undici. Disconnect only this
// subscription's loopback transport. Keep the listener subscribed throughout.
export async function resumeBook(author, reader) {
  const id = randomUUID()
  const tag = 'review.resume'
  const sends = channel('undici:client:sendHeaders')
  let socket
  let attempts = 0
  function capture({request, socket: connection}) {
    if (request.path.includes('/data/listen/') && request.path.includes(`tag=${tag}`)) {
      attempts++
      socket ??= connection
    }
  }
  sends.subscribe(capture)
  let stream
  try {
    stream = observe(reader.listen('*[_id == $id]', {id}, {
      tag, includeResult: true, enableResume: true,
      events: ['welcome', 'mutation', 'reconnect', 'welcomeback', 'reset'],
    }))
    await stream.receive('welcome')
    const first = await author.create({_id: id, _type: 'book', title: 'Before disconnect'})
    const mutation = await stream.receive('mutation')
    expect(mutation.documentId).toBe(id)
    expect(mutation.transition).toBe('appear')
    expect(mutation.previousRev).toBeUndefined()
    expect(mutation.resultRev).toBe(first._rev)
    expect(attempts).toBe(1)
    expect(socket.remoteAddress).toBe('127.0.0.1')
    stream.reset()
    socket.destroy()
    await stream.receive('reconnect')
    const missed = await author.patch(id).set({title: 'Revised during disconnect'}).commit()
    expect(attempts).toBe(1)
    await stream.receive('welcomeback')
    const resumed = await stream.receive('mutation')
    expect(stream.types()).toEqual(['reconnect', 'welcomeback', 'mutation'])
    expect(attempts).toBe(2)
    expect(resumed.previousRev).toBe(first._rev)
    expect(resumed.resultRev).toBe(missed._rev)
    expect(resumed.result.title).toBe(missed.title)
    return missed
  } finally {
    sends.unsubscribe(capture)
    stream?.close()
  }
}
