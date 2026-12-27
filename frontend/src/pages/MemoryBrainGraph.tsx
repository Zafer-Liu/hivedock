import { memo, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useMemoryFields } from '../store/memoryStore'
import { useConfirmDialog } from '../components/ConfirmDialog'
import { useTheme } from '../theme'
import { buildGraphTopology } from '../features/memory-graph/buildGraphTopology'
import { useKeywordCorpus } from '../features/memory-graph/useKeywordCorpus'
import { GraphCanvasViewport } from '../features/memory-graph/GraphCanvasViewport'
import { GraphInspectorDrawer } from '../features/memory-graph/GraphInspectorDrawer'
import { GraphToolbar } from '../features/memory-graph/GraphToolbar'
import { UNCATEGORIZED_ID, UNCATEGORIZED_PALETTE, type EffectiveLobe, type GraphViewportController } from '../features/memory-graph/types'

export const MemoryBrainGraph = memo(function MemoryBrainGraph({
  onBack,
  active = true,
}: {
  onBack?: () => void
  active?: boolean
}) {
  const { t } = useTranslation()
  const { confirm, confirmDialog } = useConfirmDialog()
  const { theme, isDark } = useTheme()
  const {
    memories, memoryDomains, importance, memoryCacheReady,
    invalidateMemoryViews, updateMemory, deleteMemory, setMemoryPinned,
  } = useMemoryFields(
    'memories', 'memoryDomains', 'importance', 'memoryCacheReady',
    'invalidateMemoryViews', 'updateMemory', 'deleteMemory', 'setMemoryPinned',
  )
  const [searchQuery, setSearchQuery] = useState('')
  const deferredSearch = useDeferredValue(searchQuery)
  const [activeLobeId, setActiveLobeId] = useState<string | null>(null)
  const [longTermOnly, setLongTermOnly] = useState(false)
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null)
  const [showCrossSynapses, setShowCrossSynapses] = useState(true)
  const [refreshing, setRefreshing] = useState(false)
  const [keywordRevision, setKeywordRevision] = useState(0)
  const viewportControllerRef = useRef<GraphViewportController | null>(null)

  const { retainFullInventory } = useMemoryFields('retainFullInventory')
  useEffect(() => {
    if (active) return retainFullInventory()
  }, [active, retainFullInventory])

  const handleRefresh = useCallback(async () => {
    if (refreshing) return
    setRefreshing(true)
    try {
      await invalidateMemoryViews().catch(() => {})
    } finally {
      setRefreshing(false)
      setKeywordRevision((value) => value + 1)
    }
  }, [refreshing, invalidateMemoryViews])

  const { corpus, loading: keywordLoading, failed: keywordFailed } = useKeywordCorpus(
    memories, active && memoryCacheReady, keywordRevision, longTermOnly,
  )
  const effectiveLobes = useMemo<EffectiveLobe[]>(() => {
    const byId = new Map(memoryDomains.map((domain) => [domain.id, domain]))
    for (const memory of corpus.memoryById.values()) {
      for (const domain of memory.domains ?? []) {
        if (!byId.has(domain.id)) byId.set(domain.id, domain)
      }
    }
    if (corpus.domains.has(UNCATEGORIZED_ID)) {
      byId.set(UNCATEGORIZED_ID, {
        id: UNCATEGORIZED_ID,
        name: t('memory.brainGraph.uncategorized'),
        description: t('memory.brainGraph.uncategorizedDesc'),
        memory_count: 0,
      })
    }
    return [...byId.values()]
      .filter((domain) => corpus.domains.has(domain.id))
      .map((domain, index) => ({
        item: { ...domain, memory_count: corpus.domains.get(domain.id)!.memoryIds.size },
        palette: UNCATEGORIZED_PALETTE,
        slotIndex: index,
      }))
  }, [memoryDomains, corpus, t])

  useEffect(() => {
    if (!active || !memoryCacheReady || keywordLoading || keywordFailed) return
    if (activeLobeId && !effectiveLobes.some((domain) => domain.item.id === activeLobeId)) {
      setActiveLobeId(null)
    }
  }, [active, memoryCacheReady, activeLobeId, effectiveLobes, keywordLoading, keywordFailed])

  const topology = useMemo(
    () => buildGraphTopology(corpus, effectiveLobes, activeLobeId, deferredSearch),
    [corpus, effectiveLobes, activeLobeId, deferredSearch],
  )
  const adjacencyMap = useMemo(() => {
    const map = new Map<string, Set<string>>()
    if (!showCrossSynapses) return map
    for (const edge of topology.edges) {
      for (const [source, target] of [[edge.sourceId, edge.targetId], [edge.targetId, edge.sourceId]]) {
        let neighbors = map.get(source)
        if (!neighbors) {
          neighbors = new Set()
          map.set(source, neighbors)
        }
        neighbors.add(target)
      }
    }
    return map
  }, [topology.edges, showCrossSynapses])

  useEffect(() => {
    if (selectedNodeId && !topology.nodeById.has(selectedNodeId)) setSelectedNodeId(null)
  }, [topology.nodeById, selectedNodeId])

  const handleSelectLobeFilter = useCallback((domainId: string | null) => {
    setActiveLobeId((current) => current === domainId ? null : domainId)
    setSelectedNodeId(null)
  }, [])
  const handleUpdateMemory = useCallback(async (id: string, content: string) => {
    await updateMemory(id, content)
  }, [updateMemory])
  const handleDeleteMemory = useCallback(async (id: string) => {
    if (await confirm({
      title: t('memory.deleteConfirm'),
      message: t('memory.deleteGlobalHint'),
      confirmLabel: t('common.delete'),
      tone: 'danger',
    })) await deleteMemory(id)
  }, [confirm, deleteMemory, t])
  const handleTogglePin = useCallback(async (id: string, pinned: boolean) => {
    await setMemoryPinned(id, pinned)
  }, [setMemoryPinned])
  const selectedNode = selectedNodeId ? topology.nodeById.get(selectedNodeId) ?? null : null

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col gap-3 overflow-hidden p-4">
      {confirmDialog}
      <GraphToolbar
        onBack={onBack}
        effectiveLobes={effectiveLobes}
        neuronCount={corpus.memoryById.size}
        keywordCount={topology.keywordCount}
        sampledMemoryCount={topology.sampledMemoryCount}
        cloudCount={topology.cloudCount}
        totalCloudCount={topology.totalCloudCount}
        crossSynapseCount={topology.edges.length}
        searchQuery={searchQuery}
        onSearchChange={setSearchQuery}
        longTermOnly={longTermOnly}
        onLongTermOnlyChange={setLongTermOnly}
        showCrossSynapses={showCrossSynapses}
        onToggleCrossSynapses={() => setShowCrossSynapses((value) => !value)}
        onZoomIn={() => viewportControllerRef.current?.zoomIn()}
        onZoomOut={() => viewportControllerRef.current?.zoomOut()}
        onResetView={() => viewportControllerRef.current?.resetCamera()}
        refreshing={refreshing || !memoryCacheReady || keywordLoading}
        onRefresh={() => { void handleRefresh() }}
        activeLobeId={activeLobeId}
        onSelectLobeFilter={handleSelectLobeFilter}
      />
      {keywordFailed && (
        <p role="alert" className="text-xs text-red-600 dark:text-red-400">
          {t('memory.brainGraph.keywordLoadFailed')}
          <button type="button" onClick={() => setKeywordRevision((value) => value + 1)} className="ml-2 underline underline-offset-2">{t('common.refresh')}</button>
        </p>
      )}
      <div className="relative flex min-h-0 flex-1 overflow-hidden rounded-lg border border-gray-200 bg-white dark:border-gray-700 dark:bg-gray-900" aria-busy={!memoryCacheReady || keywordLoading || deferredSearch !== searchQuery}>
        <GraphCanvasViewport
          active={active && memoryCacheReady}
          isDark={isDark}
          themeKey={theme}
          topology={topology}
          selectedNodeId={selectedNodeId}
          adjacencyMap={adjacencyMap}
          showCrossSynapses={showCrossSynapses}
          searchActive={deferredSearch.trim().length > 0}
          longTermOnly={longTermOnly}
          loading={!memoryCacheReady || keywordLoading}
          onSelectNode={setSelectedNodeId}
          controllerRef={viewportControllerRef}
        />
        {memoryCacheReady && selectedNode && (
          <GraphInspectorDrawer
            key={selectedNode.id}
            selectedNode={selectedNode}
            topology={topology}
            memoryById={corpus.memoryById}
            importance={importance}
            onClose={() => setSelectedNodeId(null)}
            onJumpToNode={(node) => {
              setSelectedNodeId(node.id)
              viewportControllerRef.current?.focusNodeById(node.id, 1.15)
            }}
            onTogglePin={handleTogglePin}
            onUpdateMemory={handleUpdateMemory}
            onDeleteMemory={handleDeleteMemory}
          />
        )}
      </div>
    </div>
  )
})
