import { useCallback, useEffect, useLayoutEffect, useMemo, useSyncExternalStore } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { createBrowseSection, createMemoryBrowseInventory, type MemoryBrowsePage, type MemoryBrowseRows } from '../lib/memoryBrowseInventory'
import { recordStartupPhase, timeStartupPhase } from '../lib/startupPerformance'
import type { LocalMemoryStats, MemoryDomainItem, MemoryImportance, MemoryItem } from '../types/memory'
import { useDocumentVisible } from './useVisiblePolling'

const ALL = 'all'

interface Source<S> {
  getSnapshot: () => S
  subscribe: (notify: () => void) => () => void
  activate: () => () => void
  resume: () => void
}

const skipSubscription = () => () => {}

function useSource<S>(source: Source<S>, active: boolean): S {
  const snapshot = useSyncExternalStore(active ? source.subscribe : skipSubscription, source.getSnapshot, source.getSnapshot)
  // Revoke ownership at commit, not after paint. Dispatch reads only after
  // passive effects, so StrictMode's setup/cleanup replay issues one request.
  useLayoutEffect(() => {
    if (active) return source.activate()
  }, [source, active])
  useEffect(() => {
    if (!active) return
    let cancelled = false
    queueMicrotask(() => { if (!cancelled) source.resume() })
    return () => { cancelled = true }
  }, [source, active])
  return snapshot
}

function statsSection(domainId: string, memoryType: string) {
  return createBrowseSection<LocalMemoryStats | null>(null, () => timeStartupPhase('memory_stats', () =>
    invoke<LocalMemoryStats>('local_memory_browse_stats', {
      domainId,
      memoryType: memoryType === ALL ? null : memoryType,
    })))
}

function createPageLabeler(domains: MemoryDomainItem[]) {
  const directory = new Map(domains.map(domain => [domain.id, domain]))
  const labeled = new WeakMap<MemoryBrowseRows, MemoryItem[]>()
  return (page: MemoryBrowseRows): MemoryItem[] => {
    const cached = labeled.get(page)
    if (cached) return cached
    const rows = page.items.map(item => {
      const ids = page.links[item.id]
      if (item.domains || !Array.isArray(ids) || !ids.length) return item
      return { ...item, domains: ids.map(id => directory.get(id) ?? { id, name: id, description: '', memory_count: 0 }) }
    })
    labeled.set(page, rows)
    return rows
  }
}

/** Inventory revision starts a new snapshot; importance revision only refreshes badges on loaded rows. */
export function useMemoryBrowse(domainId: string, memoryType: string, active: boolean, revision: number, domains: MemoryDomainItem[], importanceRevision = 0) {
  const visible = useDocumentVisible()
  const enabled = active && visible
  const library = useMemo(() => ({
    revision,
    stats: statsSection(ALL, ALL),
    custom: createBrowseSection<MemoryItem[]>([], () => invoke<MemoryItem[]>('local_memory_user_items')),
  }), [revision])
  const scope = useMemo(() => {
    const stats = domainId === ALL && memoryType === ALL ? library.stats : statsSection(domainId, memoryType)
    const inventory = createMemoryBrowseInventory({
      fetchPage: (cursor, limit) => timeStartupPhase('memory_l1', () =>
        invoke<MemoryBrowsePage>('local_memory_browse_page', {
          domainId,
          memoryType: memoryType === ALL ? null : memoryType,
          cursor,
          limit,
        })),
      fetchImportance: memoryIds => timeStartupPhase('memory_importance', () =>
        invoke<MemoryImportance[]>('memory_importance_list', { memoryIds })),
      onEmptyFirstPage: () => recordStartupPhase('memory_importance', 0),
      onInventoryChanged() {
        library.stats.invalidate()
        library.custom.invalidate()
        if (stats !== library.stats) stats.invalidate()
      },
    })
    return { stats, inventory }
  }, [domainId, memoryType, library])

  const inventory = useSource(scope.inventory, enabled)
  const globalStats = useSource(library.stats, enabled)
  const custom = useSource(library.custom, enabled)
  // Keep the global request alive across domain switches. In 'all', one read
  // supplies both the displayed stats and the count of the entire library.
  const scopedStats = useSource(scope.stats, enabled && scope.stats !== library.stats)
  const selectedStats = scope.stats === library.stats ? globalStats : scopedStats
  useLayoutEffect(() => {
    scope.inventory.setImportanceRevision(importanceRevision)
  }, [scope, importanceRevision])

  const labelPage = useMemo(() => createPageLabeler(domains), [domains])
  const items = useMemo(() => inventory.pages.flatMap(labelPage), [inventory.pages, labelPage])
  const retry = useCallback(() => {
    scope.inventory.retry()
    scope.stats.retry()
    if (scope.stats !== library.stats) library.stats.retry()
    library.custom.retry()
  }, [scope, library])

  return {
    items, importance: inventory.importance,
    stats: selectedStats.value, total: globalStats.value?.total ?? null, customMemories: custom.value,
    inventoryStatus: inventory.inventoryStatus, importanceStatus: inventory.importanceStatus,
    statsStatus: selectedStats.status, totalStatus: globalStats.status, customStatus: custom.status,
    loadMore: scope.inventory.loadMore, hasMore: inventory.hasMore, retry,
  }
}
