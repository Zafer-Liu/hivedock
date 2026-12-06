import type { MemoryLoadStatus } from '../store/memoryStore'
import type { MemoryImportance, MemoryItem } from '../types/memory'

const PAGE_SIZE = 80
const RANK_BATCH_SIZE = 400
const RESTART_LIMIT = 2

export interface MemoryBrowseRows {
  items: MemoryItem[]
  links: Record<string, string[]>
}

export interface MemoryBrowsePage extends MemoryBrowseRows {
  // Owned by SQLite: echo the entire cursor, including its revision, unchanged.
  next_cursor: Record<string, unknown> | null
}

// A source belongs to one input key, not to a render. Its successful reads
// survive hiding, but a completion must still own the current activation.
function createCache<S>(initial: S) {
  let snapshot = initial
  let owner: object | null = null
  const listeners = new Set<() => void>()
  return {
    getSnapshot: () => snapshot,
    subscribe(notify: () => void) {
      listeners.add(notify)
      return () => { listeners.delete(notify) }
    },
    patch(fields: Partial<S>) {
      snapshot = { ...snapshot, ...fields }
      for (const notify of listeners) notify()
    },
    guard() {
      const token = owner
      return () => token !== null && token === owner
    },
    active: () => owner !== null,
    activate(suspend: () => void) {
      const token = {}
      owner = token
      return () => {
        if (owner !== token) return
        owner = null
        suspend()
      }
    },
  }
}

export function createBrowseSection<T>(initial: T, load: () => Promise<T>) {
  const cache = createCache<{ value: T; status: MemoryLoadStatus }>({ value: initial, status: 'idle' })
  let invalidated = false
  let pending: Promise<T> | null = null
  async function read() {
    const current = cache.guard()
    if (!current() || cache.getSnapshot().status === 'loading') return
    cache.patch({ status: 'loading' })
    if (pending) await pending.catch(() => {})
    // If a cursor reports a write during this read, coalesce invalidations
    // into a fresh read instead of publishing the obsolete aggregate.
    while (current()) {
      invalidated = false
      try {
        pending = load()
        const value = await pending
        if (!current()) return
        if (!invalidated) cache.patch({ value, status: 'ready' })
      } catch {
        if (!current()) return
        if (!invalidated) cache.patch({ status: 'error' })
      } finally {
        pending = null
      }
      if (!invalidated) return
    }
  }
  return {
    getSnapshot: cache.getSnapshot,
    subscribe: cache.subscribe,
    activate: () => cache.activate(() => {
      if (cache.getSnapshot().status === 'loading') cache.patch({ status: 'idle' })
    }),
    resume: () => { if (invalidated || cache.getSnapshot().status === 'idle') void read() },
    retry: () => { if (cache.getSnapshot().status === 'error') void read() },
    invalidate: () => { invalidated = true; void read() },
  }
}

interface Inventory {
  pages: MemoryBrowseRows[]
  importance: Record<string, MemoryImportance>
  inventoryStatus: MemoryLoadStatus
  importanceStatus: MemoryLoadStatus
  hasMore: boolean
}

interface InventoryReads {
  fetchPage: (cursor: MemoryBrowsePage['next_cursor'], limit: number) => Promise<MemoryBrowsePage>
  fetchImportance: (ids: string[]) => Promise<MemoryImportance[]>
  onInventoryChanged: () => void
  onEmptyFirstPage?: () => void
}

type RankBatch = { ids: string[]; status: 'idle' | 'loading' | 'error' }

/** One domain and inventory revision. All I/O is supplied by the caller. */
export function createMemoryBrowseInventory(reads: InventoryReads) {
  const cache = createCache<Inventory>({
    pages: [], importance: {}, inventoryStatus: 'idle', importanceStatus: 'idle', hasMore: false,
  })
  const seen = new Set<string>()
  let cursor: MemoryBrowsePage['next_cursor'] = null
  let needsFirst = true
  let restarts = 0
  let pageRequest: Promise<MemoryBrowsePage> | null = null
  let batches: RankBatch[] = []
  let ranking = false
  let importanceRevision: number | undefined

  function rankStatus(): MemoryLoadStatus {
    if (batches.some(batch => batch.status === 'error')) return 'error'
    return batches.length ? 'loading' : 'ready'
  }

  // Separate queue from pagination: a slow ranking read never blocks loadMore.
  // The queue identity also invalidates ranking reads after a pin/refresh.
  async function readRanks() {
    const current = cache.guard()
    if (!current() || !batches.length) return
    const status = rankStatus()
    if (cache.getSnapshot().importanceStatus !== status) cache.patch({ importanceStatus: status })
    if (ranking) return
    const batch = batches.find(batch => batch.status === 'idle')
    if (!batch) return
    const traversal = batches
    ranking = true
    batch.status = 'loading'
    try {
      const records = await reads.fetchImportance(batch.ids)
      if (!current() || traversal !== batches) return
      const importance: Record<string, MemoryImportance> = Object.assign(Object.create(null), cache.getSnapshot().importance)
      // A refreshed batch replaces even now-missing records; failed batches
      // keep their last successful badges until retry succeeds.
      for (const id of batch.ids) delete importance[id]
      for (const record of records) importance[record.memory_id] = record
      batches.splice(batches.indexOf(batch), 1)
      cache.patch({ importance, importanceStatus: rankStatus() })
    } catch {
      if (!current() || traversal !== batches) return
      batch.status = 'error'
      cache.patch({ importanceStatus: 'error' })
    } finally {
      ranking = false
      void readRanks()
    }
  }

  async function readPage() {
    const current = cache.guard()
    if (!current() || cache.getSnapshot().inventoryStatus === 'loading' || (!needsFirst && !cursor)) return
    cache.patch({ inventoryStatus: 'loading' })
    // An obsolete read can't be aborted. On the same input wait for it to
    // finish rather than reading the same cursor in parallel on resume.
    if (pageRequest) await pageRequest.catch(() => {})
    while (current()) {
      let request: Promise<MemoryBrowsePage> | null = null
      try {
        request = reads.fetchPage(cursor, PAGE_SIZE)
        pageRequest = request
        const page = await request
        if (!current()) return
        if (cursor && page.next_cursor && JSON.stringify(cursor) === JSON.stringify(page.next_cursor)) {
          throw new Error('Non-advancing memory browse cursor')
        }
        const replace = needsFirst
        if (replace) {
          seen.clear()
          batches = [] // Late importance for the previous traversal cannot enter the new one.
        }
        const items = page.items.filter(item => {
          if (seen.has(item.id)) return false
          seen.add(item.id)
          return true
        })
        if (items.length) batches.push({ ids: items.map(item => item.id), status: 'idle' })
        else if (replace) reads.onEmptyFirstPage?.()
        const rows = { items, links: page.links }
        cursor = page.next_cursor
        needsFirst = false
        cache.patch({
          pages: replace ? [rows] : [...cache.getSnapshot().pages, rows],
          ...(replace ? { importance: {} } : {}),
          inventoryStatus: 'ready', importanceStatus: rankStatus(), hasMore: cursor !== null,
        })
        void readRanks()
        return
      } catch (error) {
        if (!current()) return
        const message = error instanceof Error ? error.message : String(error)
        if (cursor && message.startsWith('MEMORY_INVENTORY_CHANGED:')) {
          // Never append to this traversal again. Keep its rows visible until
          // the replacement first page succeeds (also if that read fails).
          cursor = null
          needsFirst = true
          cache.patch({ hasMore: false })
          reads.onInventoryChanged()
          if (restarts < RESTART_LIMIT) { restarts += 1; continue }
        }
        cache.patch({ inventoryStatus: 'error' })
        return
      } finally {
        if (pageRequest === request) pageRequest = null
      }
    }
  }

  return {
    getSnapshot: cache.getSnapshot,
    subscribe: cache.subscribe,
    resume() {
      if (needsFirst && cache.getSnapshot().inventoryStatus === 'idle') void readPage()
      void readRanks()
    },
    activate: () => cache.activate(() => {
      // A hidden append doesn't consume its cursor; it requires another click.
      if (cache.getSnapshot().inventoryStatus === 'loading') cache.patch({ inventoryStatus: needsFirst ? 'idle' : 'ready' })
      for (const batch of batches) if (batch.status === 'loading') batch.status = 'idle'
      if (cache.getSnapshot().importanceStatus === 'loading') cache.patch({ importanceStatus: 'idle' })
    }),
    loadMore: () => { if (cache.getSnapshot().inventoryStatus === 'ready' && cursor) void readPage() },
    setImportanceRevision(revision: number) {
      if (Object.is(importanceRevision, revision)) return
      importanceRevision = revision
      if (!seen.size) return // A pending first page will enqueue its own IDs.
      const ids = [...seen]
      batches = []
      for (let i = 0; i < ids.length; i += RANK_BATCH_SIZE) {
        batches.push({ ids: ids.slice(i, i + RANK_BATCH_SIZE), status: 'idle' })
      }
      cache.patch({ importanceStatus: cache.active() ? 'loading' : 'idle' })
      void readRanks()
    },
    retry() {
      if (!cache.active()) return
      if (cache.getSnapshot().inventoryStatus === 'error') { restarts = 0; void readPage() }
      if (batches.some(batch => batch.status === 'error')) {
        for (const batch of batches) if (batch.status === 'error') batch.status = 'idle'
        cache.patch({ importanceStatus: 'loading' })
        void readRanks()
      }
    },
  }
}
