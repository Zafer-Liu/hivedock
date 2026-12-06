import assert from 'node:assert/strict'
import test from 'node:test'
import { setImmediate as nextTurn } from 'node:timers/promises'
import { createMemoryBrowseInventory } from '../src/lib/memoryBrowseInventory.ts'

const changed = 'MEMORY_INVENTORY_CHANGED: restart from the first page'
const cursor = value => ({ opaque: value })
const rank = (id, pinned = false) => ({
  memory_id: id, pinned, score: pinned ? 100 : 20, supporting_sessions: 0,
  supporting_agents: 0, duplicate_count: 0, recall_count: 0, updated_at: '',
})

function fixture(fetchRanks = async ids => ids.map(id => rank(id))) {
  const pages = [], rankings = []
  let invalidations = 0
  const browse = createMemoryBrowseInventory({
    fetchPage(cursor, limit) {
      const request = Promise.withResolvers()
      pages.push({ cursor, limit, ...request })
      return request.promise
    },
    fetchImportance(ids) {
      rankings.push(ids)
      return fetchRanks(ids)
    },
    onInventoryChanged() { invalidations++ },
  })
  browse.setImportanceRevision(0)
  return {
    browse, pages, rankings, snapshot: browse.getSnapshot,
    invalidations: () => invalidations,
    ids: () => browse.getSnapshot().pages.flatMap(page => page.items.map(item => item.id)),
    show() {
      const hide = browse.activate()
      browse.resume()
      return hide
    },
    async answer(ids, next_cursor = null, version = 'v1') {
      pages.at(-1).resolve({
        items: ids.map(id => ({ id, memory: `${version}:${id}` })), next_cursor,
        links: Object.fromEntries(ids.map(id => [id, [version]])),
      })
      await nextTurn() // Drain promise continuations without sleeping or polling.
    },
  }
}

test('activation reads one bounded page and reuses a completed snapshot when shown again', async () => {
  const h = fixture()
  h.browse.resume()
  assert.equal(h.pages.length, 0)
  const hide = h.show()
  h.browse.resume()
  h.browse.loadMore()
  assert.equal(h.pages.length, 1)
  assert.equal(h.pages[0].cursor, null)
  assert.equal(h.pages[0].limit, 80)
  await h.answer(['first'], cursor('more'))
  assert.equal(h.snapshot().inventoryStatus, 'ready')
  assert.equal(h.snapshot().hasMore, true)
  const cached = h.snapshot().pages
  hide()
  h.show()
  await nextTurn()
  assert.equal(h.snapshot().pages, cached)
  assert.equal(h.pages.length, 1)
  assert.deepEqual(h.rankings, [['first']])
})

test('concurrent loadMore shares a cursor; an append error retains rows and retries only that page', async () => {
  const h = fixture(), next = cursor('next')
  h.show()
  await h.answer(['a'], next)
  h.browse.loadMore()
  h.browse.loadMore()
  assert.equal(h.pages.length, 2)
  assert.equal(h.pages[1].cursor, next)
  h.pages[1].reject(new Error('read failed'))
  await nextTurn()
  assert.equal(h.snapshot().inventoryStatus, 'error')
  assert.deepEqual(h.ids(), ['a'])
  h.browse.retry()
  h.browse.retry()
  assert.equal(h.pages.length, 3)
  assert.equal(h.pages[2].cursor, next)
  await h.answer(['a', 'b', 'b'])
  h.browse.loadMore()
  assert.deepEqual(h.ids(), ['a', 'b'])
  assert.deepEqual(h.rankings, [['a'], ['b']])
  assert.equal(h.snapshot().hasMore, false)
  assert.equal(h.pages.length, 3)
})

test('a changed cursor replaces rows, links and rankings together, even if old rankings arrive late', async () => {
  const oldRanks = Promise.withResolvers()
  const h = fixture(ids => ids.includes('gone') ? oldRanks.promise : Promise.resolve(ids.map(id => rank(id))))
  const next = cursor('old')
  h.show()
  await h.answer(['shared', 'gone'], next)
  h.browse.loadMore()
  h.pages[1].reject(changed)
  await nextTurn()
  assert.deepEqual(h.pages.map(p => p.cursor), [null, next, null])
  assert.deepEqual(h.ids(), ['shared', 'gone'])
  await h.answer(['shared', 'new'], null, 'v2')
  oldRanks.resolve([rank('shared', true), rank('gone', true)])
  await nextTurn()
  assert.deepEqual(h.ids(), ['shared', 'new'])
  assert.deepEqual(h.snapshot().pages[0].links, { shared: ['v2'], new: ['v2'] })
  assert.equal(h.snapshot().pages[0].items[0].memory, 'v2:shared')
  assert.equal(h.snapshot().importance.gone, undefined)
  assert.equal(h.snapshot().importance.shared.pinned, false)
  assert.equal(h.invalidations(), 1)
})

test('repeated cursor invalidation stops after two automatic restarts until explicit retry', async () => {
  const h = fixture(), cursors = ['a', 'b', 'c'].map(cursor)
  h.show()
  for (const next of cursors) {
    await h.answer([next.opaque], next)
    h.browse.loadMore()
    h.pages.at(-1).reject(changed)
    await nextTurn()
  }
  assert.deepEqual(h.pages.map(p => p.cursor), cursors.flatMap(c => [null, c]))
  assert.deepEqual(h.ids(), ['c'])
  assert.equal(h.snapshot().inventoryStatus, 'error')
  h.browse.retry()
  assert.equal(h.pages.length, 7)
  assert.equal(h.pages[6].cursor, null)
  await h.answer(['recovered'])
  assert.deepEqual(h.ids(), ['recovered'])
})

test('pin revision refreshes only loaded ranks in batches of 400 and preserves the pages and next cursor', async () => {
  let pinned = false
  const ids = Array.from({ length: 480 }, (_, i) => `id${i}`)
  const h = fixture(async batch => batch.filter(id => !pinned || id !== ids[1]).map(id => rank(id, pinned && id === ids[0])))
  let next
  h.show()
  for (let i = 0; i < ids.length; i += 80) {
    if (i) h.browse.loadMore()
    next = cursor(i + 80)
    await h.answer(ids.slice(i, i + 80), next)
  }
  const cached = h.snapshot().pages
  assert.deepEqual(h.rankings.map(batch => batch.length), [80, 80, 80, 80, 80, 80])
  pinned = true
  h.browse.setImportanceRevision(1)
  h.browse.setImportanceRevision(1)
  await nextTurn()
  assert.equal(h.pages.length, 6)
  assert.equal(h.snapshot().pages, cached)
  assert.deepEqual(h.rankings.slice(6), [ids.slice(0, 400), ids.slice(400)])
  assert.equal(h.snapshot().importance[ids[0]].pinned, true)
  assert.equal(h.snapshot().importance[ids[1]], undefined)
  assert.equal(h.invalidations(), 0)
  h.browse.loadMore()
  assert.equal(h.pages[6].cursor, next)
  await h.answer(['last'])
})

test('a pin revision and concurrent append discard older ranking work without losing the new page', async () => {
  const stale = Promise.withResolvers()
  let pinned = false
  const h = fixture(ids => pinned ? Promise.resolve(ids.map(id => rank(id, true))) : stale.promise)
  h.show()
  await h.answer(['a'], cursor('more'))
  h.browse.loadMore()
  pinned = true
  h.browse.setImportanceRevision(1)
  await h.answer(['b'])
  const published = []
  const unsubscribe = h.browse.subscribe(() => published.push(h.snapshot().importance.a?.pinned))
  stale.resolve([rank('a', false)])
  await nextTurn()
  unsubscribe()
  assert.deepEqual(h.ids(), ['a', 'b'])
  assert.deepEqual(h.rankings, [['a'], ['a'], ['b']])
  assert.equal(published.includes(false), false, 'never publish even a transient stale badge')
  assert.equal(h.snapshot().importance.a.pinned, true)
  assert.equal(h.snapshot().importance.b.pinned, true)
  assert.equal(h.pages.length, 2)
})

test('a hidden append cannot publish after reactivation or consume the cached continuation', async () => {
  const h = fixture(), next = cursor('keep')
  const hide = h.show()
  await h.answer(['cached'], next)
  h.browse.loadMore()
  hide()
  h.browse.loadMore()
  h.show()
  assert.deepEqual(h.ids(), ['cached'])
  assert.equal(h.snapshot().inventoryStatus, 'ready') // No automatic append on return.
  h.browse.loadMore()
  assert.equal(h.pages.length, 2) // Wait for the non-cancellable stale read.
  await h.answer(['late'])
  assert.deepEqual(h.ids(), ['cached'])
  assert.equal(h.pages.length, 3)
  assert.equal(h.pages[2].cursor, next)
  await h.answer(['fresh'])
  assert.deepEqual(h.ids(), ['cached', 'fresh'])
  assert.deepEqual(h.rankings, [['cached'], ['fresh']])
})
