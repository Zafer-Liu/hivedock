import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { listen } from '@tauri-apps/api/event'
import { open } from '@tauri-apps/plugin-dialog'
import {
  Brain, Search, Trash2, CheckCircle2, XCircle, Loader2, X,
  Webhook, RefreshCw, ChevronDown, ChevronUp, Star, Database, FolderOpen,
  ChevronRight, CheckSquare,
} from 'lucide-react'
import { useMemoryFields } from '../store/memoryStore'
import { useMcpFields } from '../store/mcpStore'
import { useTelemetryFields } from '../store/telemetryStore'
import { useVisiblePolling } from '../hooks/useVisiblePolling'
import { useMemoryBrowse } from '../hooks/useMemoryBrowse'
import { ErrorRecovery } from '../components/ErrorRecovery'
import type { FilterDeletePreview, HookStatus, MemoryDomainItem, MemoryImportResult, MemoryItem, MemoryRetrievalResponse } from '../types/memory'
import { PLAZA_MEMORY_ID_PREFIX } from '../types/plaza'
import { MemoryItemCard } from '../components/MemoryItemCard'
import { MemoryLayerCards, MemorySectionStatus } from '../features/memory/MemoryLayerCards'
import { MemoryRefinementPanel } from '../components/MemoryRefinementPanel'
import { DreamingSummary } from '../components/DreamingSummary'
import { AnnualLetterSummary } from '../components/AnnualLetterSummary'
import { MemoryRecallInspector } from '../components/MemoryRecallInspector'
import { CurrentMemoryEvidence } from '../components/MemoryEvidencePanel'
import { VirtualList } from '../components/VirtualList'
import { CloudVaultCard } from '../components/CloudVaultCard'
import { Modal } from '../components/Modal'
import { HoneycombIcon } from '../features/memory-graph/HoneycombIcon'
import { HiveSwarmTopology, type HiveSwarmClient, type HiveSwarmEvent } from '../components/HiveSwarmTopology'
import { sourceLabel } from '../components/ConversationDialog'
import { formatLocalDateTime as localTime } from '../lib/dateTime'
import { compactTokenCount } from '../lib/compactNumber'
import { extractionFailure, memoryMessage, retrievalStatusKey } from '../lib/memoryMessages'
import { isCaptureReady, isInjectionReady } from '../lib/memoryAgentStatus'
import { afterNextPaint, recordStartupPhase } from '../lib/startupPerformance'

const memoryKey = (memory: MemoryItem) => memory.id

const MEMORY_TYPE_OPTIONS = [
  'fact',
  'decision',
  'constraint',
  'preference_candidate',
  'open_item',
  'summary',
] as const

function normalizeMemoryTypeFilter(raw?: string | null): string {
  const lower = (raw ?? '').trim().toLowerCase()
  if (lower === 'preference' || lower === 'profile' || lower === 'preference_candidate') {
    return 'preference_candidate'
  }
  if (lower === 'conversation') return 'fact'
  return lower
}

export const MemoryCenter = memo(function MemoryCenter({ onOpenUsage, onOpenGraph, onOpenPending, onOpenOrganized, onOpenDreaming, onOpenLetter, onOpenCapture, onOpenInjection, onOpenCloudSettings, active = true }: { onOpenUsage?: () => void; onOpenGraph?: () => void; onOpenPending?: () => void; onOpenOrganized?: () => void; onOpenDreaming?: () => void; onOpenLetter?: () => void; onOpenCapture?: () => void; onOpenInjection?: () => void; onOpenCloudSettings?: () => void; active?: boolean }) {
  const { t } = useTranslation()
  const { memoryDomains, selectedMemoryDomainId, selectedMemoryType, loading, lastSearchResults, lastSearchQuery, lastSearchRetrieval, inventoryRevision, invalidateMemoryViews, ingestStatus, memoryInjectionLogs, checkIngest, loadMemoryLayers, loadMemoryInjectionLogs, organizeConversations, cancelOrganize, importMemoryFolder, search, loadMemoryDomains, setSelectedMemoryDomain, setSelectedMemoryType, resetL1ForReextraction, updateMemory, deleteMemory, deleteMemoriesBatch, previewFilterDelete, deleteMemoriesByFilter, refreshImportance, setMemoryPinned, hookStatus, qoderHookStatus, codexHookStatus, workbuddyHookStatus, dshHookStatus, geminiHookStatus, antigravityHookStatus, minimaxHookStatus, kimiHookStatus, copilotHookStatus, zcodeHookStatus, agentSources, loadAgentSources } = useMemoryFields('memoryDomains', 'selectedMemoryDomainId', 'selectedMemoryType', 'loading', 'lastSearchResults', 'lastSearchQuery', 'lastSearchRetrieval', 'inventoryRevision', 'invalidateMemoryViews', 'ingestStatus', 'memoryInjectionLogs', 'checkIngest', 'loadMemoryLayers', 'loadMemoryInjectionLogs', 'organizeConversations', 'cancelOrganize', 'importMemoryFolder', 'search', 'loadMemoryDomains', 'setSelectedMemoryDomain', 'setSelectedMemoryType', 'resetL1ForReextraction', 'updateMemory', 'deleteMemory', 'deleteMemoriesBatch', 'previewFilterDelete', 'deleteMemoriesByFilter', 'refreshImportance', 'setMemoryPinned', 'hookStatus', 'qoderHookStatus', 'codexHookStatus', 'workbuddyHookStatus', 'dshHookStatus', 'geminiHookStatus', 'antigravityHookStatus', 'minimaxHookStatus', 'kimiHookStatus', 'copilotHookStatus', 'zcodeHookStatus', 'agentSources', 'loadAgentSources')
  const { importanceRevision } = useMemoryFields('importanceRevision')
  const { memoryMcp, checkMemoryMcp, dshBridge, loadDshBridge } = useMcpFields('memoryMcp', 'checkMemoryMcp', 'dshBridge', 'loadDshBridge')
  const browse = useMemoryBrowse(selectedMemoryDomainId, selectedMemoryType, active, inventoryRevision, memoryDomains, importanceRevision)
  const { memoryLoadState, applyRecallResponse, lastSearchEvidenceAccess } = useMemoryFields('memoryLoadState', 'applyRecallResponse', 'lastSearchEvidenceAccess')
  const { telemetrySummary, telemetryLiveStatus, telemetryEvents, checkTelemetry } = useTelemetryFields('telemetrySummary', 'telemetryLiveStatus', 'telemetryEvents', 'checkTelemetry')

  const [query, setQuery] = useState('')
  const [topK, setTopK] = useState(10)
  const [recallInspector, setRecallInspector] = useState<{ requestId?: string } | null>(null)
  useEffect(() => { if (!active) setRecallInspector(null) }, [active])
  const handleTraceRerun = useCallback((response: MemoryRetrievalResponse) => {
    applyRecallResponse(response)
    setQuery(response.query ?? '')
    const limit = response.retrieval?.result_limit
    if (typeof limit === 'number' && Number.isFinite(limit)) setTopK(Math.max(1, Math.min(50, Math.trunc(limit))))
  }, [applyRecallResponse])
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)
  const [editing, setEditing] = useState<MemoryItem | null>(null)
  const [editContent, setEditContent] = useState('')
  const [deleteTarget, setDeleteTarget] = useState<MemoryItem | null>(null)
  const [deleteDontAsk, setDeleteDontAsk] = useState(false)
  const [selectionMode, setSelectionMode] = useState(false)
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set())
  const [batchDeleteConfirmOpen, setBatchDeleteConfirmOpen] = useState(false)
  const [batchDeleting, setBatchDeleting] = useState(false)
  const [filterDeleteOpen, setFilterDeleteOpen] = useState(false)
  const [filterDeleteLoading, setFilterDeleteLoading] = useState(false)
  const [filterDeletePreview, setFilterDeletePreview] = useState<FilterDeletePreview | null>(null)
  const [filterDeleteIncludeUser, setFilterDeleteIncludeUser] = useState(false)
  const [filterDeleting, setFilterDeleting] = useState(false)
  useEffect(() => {
    setSelectedIds(new Set())
  }, [selectedMemoryDomainId, selectedMemoryType, selectionMode])
  // 「不再提醒」的直删路径要调用组件后部声明的 confirmDelete：用
  // latest-ref 桥接（函数声明提升，渲染时即可赋值），保持 handleDelete
  // 的稳定引用。
  const confirmDeleteRef = useRef<((item: MemoryItem) => Promise<void>) | null>(null)
  // latest-ref 桥接：每次渲染提交后同步组件后部声明的 confirmDelete，
  // 供「不再提醒」的直删路径调用（函数声明提升，回调执行时已定义）。
  useEffect(() => {
    confirmDeleteRef.current = confirmDelete
  })
  const [refreshing, setRefreshing] = useState(false)
  const [organizingConversations, setOrganizingConversations] = useState(false)
  const [importingMemories, setImportingMemories] = useState(false)
  const [memoryImportResult, setMemoryImportResult] = useState<MemoryImportResult | null>(null)
  const [refreshingImportance, setRefreshingImportance] = useState(false)
  const [ingestOpen, setIngestOpen] = useState(() => localStorage.getItem('memory.swarmOpen') !== 'false')
  useEffect(() => { localStorage.setItem('memory.swarmOpen', String(ingestOpen)) }, [ingestOpen])
  useEffect(() => {
    if (active && ingestOpen) {
      void checkMemoryMcp().catch(() => {})
      void loadDshBridge().catch(() => {})
    }
  }, [active, ingestOpen, checkMemoryMcp, loadDshBridge])

  // Real-time swarm triggers: bees fly on new capture/injection events and continuously while a source is actively running.
  const [swarmLiveEvents, setSwarmLiveEvents] = useState<HiveSwarmEvent[]>([])
  const swarmSeqRef = useRef(0)
  const seenCaptureIdRef = useRef<number | null>(null)
  const seenInjectionIdRef = useRef<number | null>(null)

  const pollSwarmTriggers = useCallback(async () => {
    await Promise.allSettled([
      checkTelemetry({ events: true, limit: 20 }),
      loadMemoryInjectionLogs(),
    ])
  }, [checkTelemetry, loadMemoryInjectionLogs])

  useVisiblePolling(pollSwarmTriggers, 3_000, active && ingestOpen)

  useEffect(() => {
    if (!active || !ingestOpen) return
    const subscription = listen('telemetry-updated', () => { void pollSwarmTriggers() })
    return () => { void subscription.then((unlisten) => unlisten()) }
  }, [active, ingestOpen, pollSwarmTriggers])

  useEffect(() => {
    if (telemetryEvents.length === 0) return
    const maxId = telemetryEvents.reduce((acc, ev) => Math.max(acc, ev.id), 0)
    if (seenCaptureIdRef.current === null) {
      seenCaptureIdRef.current = maxId
      return
    }
    const fresh = telemetryEvents.filter((ev) => ev.id > seenCaptureIdRef.current!)
    if (fresh.length === 0) return
    seenCaptureIdRef.current = maxId
    const pulses: HiveSwarmEvent[] = fresh
      .slice()
      .reverse()
      .map((ev) => ({
        seq: ++swarmSeqRef.current,
        clientId: ev.source,
        direction: 'collect',
        detail: ev.event_type,
      }))
    setSwarmLiveEvents((prev) => [...prev.slice(-24), ...pulses])
  }, [telemetryEvents])

  useEffect(() => {
    if (memoryInjectionLogs.length === 0) return
    const maxId = memoryInjectionLogs.reduce((acc, log) => Math.max(acc, log.id), 0)
    if (seenInjectionIdRef.current === null) {
      seenInjectionIdRef.current = maxId
      return
    }
    const fresh = memoryInjectionLogs.filter(
      (log) => log.id > seenInjectionIdRef.current! && !(log.tool_name === 'prompt_inject' && !log.detail),
    )
    seenInjectionIdRef.current = maxId
    if (fresh.length === 0) return
    const pulses: HiveSwarmEvent[] = fresh
      .slice()
      .reverse()
      .map((log) => ({
        seq: ++swarmSeqRef.current,
        clientId: log.client_name,
        direction: 'distribute',
        detail: log.tool_name,
      }))
    setSwarmLiveEvents((prev) => [...prev.slice(-24), ...pulses])
  }, [memoryInjectionLogs])
  const [resettingL1, setResettingL1] = useState(false)
  const [resetL1ConfirmOpen, setResetL1ConfirmOpen] = useState(false)
  // Cached sections and local editor state stay visible during background reads.
  const domainFilterReady = selectedMemoryDomainId === 'all' || memoryLoadState.domains === 'ready'
  const inventoryReady = browse.inventoryStatus === 'ready' && domainFilterReady
  const visibleMemories = browse.items
  const visibleSearchResults = useMemo(() => {
    return lastSearchResults.filter((memory) => {
      const domainOk = selectedMemoryDomainId === 'all'
        || (memory.domains ?? []).some((domain) => domain.id === selectedMemoryDomainId)
      const typeOk = selectedMemoryType === 'all'
        || normalizeMemoryTypeFilter(memory.memory_type) === selectedMemoryType
      return domainOk && typeOk
    })
  }, [lastSearchResults, selectedMemoryDomainId, selectedMemoryType])
  const hasActiveFilter = selectedMemoryDomainId !== 'all' || selectedMemoryType !== 'all'
  const activeFilterSummary = useMemo(() => {
    const parts: string[] = []
    if (selectedMemoryDomainId !== 'all') {
      const dom = memoryDomains.find((d) => d.id === selectedMemoryDomainId)
      parts.push(dom?.name ?? selectedMemoryDomainId)
    }
    if (selectedMemoryType !== 'all') {
      parts.push(t(`memory.type.${selectedMemoryType}`, { defaultValue: selectedMemoryType }))
    }
    return parts.join(' · ')
  }, [selectedMemoryDomainId, selectedMemoryType, memoryDomains, t])
  const visibleStats = browse.stats

  useEffect(() => {
    const started = performance.now()
    const cancelPaintTiming = afterNextPaint(() => recordStartupPhase('memory_shell_painted', performance.now() - started))
    // Each section publishes independently. SQLite inventory does not depend
    // on the optional semantic engine becoming available.
    void loadMemoryDomains().catch(() => {})
    void loadMemoryLayers().catch(() => {})
    // Token reconciliation remains an application-start background job.
    return cancelPaintTiming
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // L2/L3 后台自动重算：重算完成事件到达时刷新已挂载页的文档（开关与
  // 间隔在设置页）。
  useEffect(() => {
    const layers = listen('memory-layers-updated', () => { void loadMemoryLayers(true).catch(() => {}) })
    const vault = listen('memory-vault-updated', () => {
      void Promise.allSettled([invalidateMemoryViews(), loadMemoryLayers(true)])
    })
    const subscriptions = Promise.allSettled([layers, vault])
    return () => { void subscriptions.then((results) => {
      for (const result of results) if (result.status === 'fulfilled') result.value()
    }) }
  }, [invalidateMemoryViews, loadMemoryLayers])

  const { checkHookStatuses } = useMemoryFields('checkHookStatuses')
  const refreshProgress = useCallback(() => checkIngest({ hooks: false }), [checkIngest])
  const refreshSummary = useCallback(() => checkTelemetry(), [checkTelemetry])
  const refreshConfiguration = useCallback(() => Promise.all([checkHookStatuses(), loadAgentSources()]), [checkHookStatuses, loadAgentSources])
  useVisiblePolling(refreshProgress, organizingConversations || ingestStatus?.manual_extraction_running ? 2_000 : 10_000, active)
  useVisiblePolling(refreshSummary, 10_000, active)
  useVisiblePolling(refreshConfiguration, 120_000, active)

  const flash = useCallback((kind: 'ok' | 'err', text: string) => {
    const next = { kind, text }
    setNotice(next)
    if (kind === 'ok') setTimeout(() => setNotice(current => current === next ? null : current), 3500)
  }, [])

  const openEdit = useCallback((item: MemoryItem) => {
    setEditing(item)
    setEditContent(item.memory)
  }, [])

  const handleDelete = useCallback((item: MemoryItem) => {
    // 「不再提醒」后直接执行：删除会经云保险库墓碑同步到所有设备。
    // 不先 setDeleteTarget，避免确认弹窗闪开并抢走焦点。
    if (localStorage.getItem('memory.deleteWithSourceSkipConfirm') === '1') {
      void confirmDeleteRef.current?.(item)
      return
    }
    setDeleteDontAsk(false)
    setDeleteTarget(item)
  }, [])

  const handleRefreshImportance = useCallback(async () => {
    if (refreshingImportance) return
    setRefreshingImportance(true)
    try {
      const result = await refreshImportance()
      flash('ok', result.message)
    } catch (error) {
      flash('err', `${t('common.failed')}: ${String(error)}`)
    } finally {
      setRefreshingImportance(false)
    }
  }, [refreshingImportance, refreshImportance, flash, t])

  const handlePinMemory = useCallback(async (memoryId: string, pinned: boolean) => {
    if (refreshingImportance) return
    setRefreshingImportance(true)
    try {
      const result = await setMemoryPinned(memoryId, pinned)
      flash('ok', result.message)
    } catch (error) {
      flash('err', `${t('common.failed')}: ${String(error)}`)
    } finally {
      setRefreshingImportance(false)
    }
  }, [setMemoryPinned, refreshingImportance, flash, t])

  async function handleSearch() {
    if (!query.trim() || loading || !domainFilterReady) return
    try {
      await search(query.trim(), topK)
    } catch (e) {
      flash('err', `${t('common.failed')}: ${String(e)}`)
    }
  }

  async function handleRefresh() {
    if (refreshing) return
    setRefreshing(true)
    const results = await Promise.allSettled([
      invalidateMemoryViews(),
      loadMemoryLayers(true),
      checkIngest(),
      loadAgentSources(),
      checkTelemetry({ backfill: true, refreshUsage: true, limit: 50 }),
    ])
    setRefreshing(false)
    const failure = results.find((result) => result.status === 'rejected')
    flash(failure ? 'err' : 'ok', failure ? t('memory.refreshFailed') : t('memory.refreshDone'))
  }

  function requestResetL1() {
    if (!resettingL1) setResetL1ConfirmOpen(true)
  }

  async function confirmResetL1() {
    if (resettingL1) return
    setResettingL1(true)
    try {
      const result = await resetL1ForReextraction()
      setResetL1ConfirmOpen(false)
      flash('ok', t('memory.l1ResetToast', { clearedL1: result.cleared_l1, clearedDerived: result.cleared_derived_documents, requeued: result.requeued_conversations }))
    } catch (error) { flash('err', `${t('common.failed')}: ${String(error)}`) } finally { setResettingL1(false) }
  }

  async function handleOrganizeConversations() {
    if (organizingConversations || ingestStatus?.manual_extraction_running) return
    setOrganizingConversations(true)
    try {
      const result = await organizeConversations()
      flash(result.cancelled ? 'ok' : result.failed ? 'err' : 'ok', result.cancelled
        ? t('memory.organizeConversationsInterrupted', { succeeded: result.succeeded, failed: result.failed })
        : t('memory.organizeDoneToast', { succeeded: result.succeeded, failed: result.failed, reason: result.failure_reasons[0] ? t('memory.organizeDoneReason', { reason: extractionFailure(result.failure_reasons[0], t) }) : '' }))
    } catch (error) { flash('err', `${t('common.failed')}: ${String(error)}`) } finally { setOrganizingConversations(false) }
  }

  async function handleCancelOrganize() {
    try { await cancelOrganize() } catch (error) { flash('err', `${t('common.failed')}: ${String(error)}`) }
  }

  async function handleImportMemoryFolder() {
    if (importingMemories) return
    const selected = await open({ directory: true, multiple: false, title: t('memory.importDialogTitle') })
    if (!selected || Array.isArray(selected)) return
    setImportingMemories(true)
    setMemoryImportResult(null)
    try {
      const result = await importMemoryFolder(selected)
      setMemoryImportResult(result)
      flash('ok', result.message)
    } catch (error) {
      flash('err', `${t('common.failed')}: ${String(error)}`)
    } finally { setImportingMemories(false) }
  }

  async function handleSaveEdit() {
    if (!editing) return
    try {
      await updateMemory(editing.id, editContent)
      flash('ok', t('memory.updated'))
      setEditing(null)
    } catch (e) {
      flash('err', `${t('common.failed')}: ${String(e)}`)
    }
  }

  const handleToggleSelect = useCallback((item: MemoryItem) => {
    if (item.id.startsWith(PLAZA_MEMORY_ID_PREFIX)) return
    setSelectedIds((prev) => {
      const next = new Set(prev)
      if (next.has(item.id)) next.delete(item.id)
      else next.add(item.id)
      return next
    })
  }, [])

  const handleSelectAllLoaded = useCallback(() => {
    setSelectedIds(new Set(
      visibleMemories
        .filter((item) => !item.id.startsWith(PLAZA_MEMORY_ID_PREFIX))
        .map((item) => item.id),
    ))
  }, [visibleMemories])

  async function confirmBatchDelete() {
    if (batchDeleting || selectedIds.size === 0) return
    setBatchDeleting(true)
    try {
      const result = await deleteMemoriesBatch([...selectedIds])
      setSelectedIds(new Set())
      setBatchDeleteConfirmOpen(false)
      setSelectionMode(false)
      flash('ok', result.skipped_plaza > 0
        ? t('memory.batchDeleteDoneWithSkipped', { deleted: result.deleted, skipped: result.skipped_plaza })
        : t('memory.batchDeleteDone', { deleted: result.deleted }))
    } catch (error) {
      flash('err', `${t('common.failed')}: ${String(error)}`)
    } finally {
      setBatchDeleting(false)
    }
  }

  async function openFilterDeleteModal() {
    if (!hasActiveFilter) return
    setFilterDeleteOpen(true)
    setFilterDeleteIncludeUser(false)
    setFilterDeletePreview(null)
    setFilterDeleteLoading(true)
    try {
      const preview = await previewFilterDelete(selectedMemoryDomainId, selectedMemoryType)
      setFilterDeletePreview(preview)
    } catch (error) {
      setFilterDeleteOpen(false)
      flash('err', `${t('common.failed')}: ${String(error)}`)
    } finally {
      setFilterDeleteLoading(false)
    }
  }

  async function confirmFilterDelete() {
    if (filterDeleting || !filterDeletePreview) return
    const targetCount = filterDeleteIncludeUser ? filterDeletePreview.total_matched : filterDeletePreview.auto_count
    if (targetCount === 0) return
    setFilterDeleting(true)
    try {
      const result = await deleteMemoriesByFilter(selectedMemoryDomainId, selectedMemoryType, filterDeleteIncludeUser)
      setFilterDeleteOpen(false)
      setFilterDeletePreview(null)
      setSelectedIds(new Set())
      flash('ok', result.skipped_plaza > 0
        ? t('memory.filterDeleteDoneWithSkipped', { deleted: result.deleted, skipped: result.skipped_plaza })
        : t('memory.filterDeleteDone', { deleted: result.deleted }))
    } catch (error) {
      flash('err', `${t('common.failed')}: ${String(error)}`)
    } finally {
      setFilterDeleting(false)
    }
  }

  async function confirmDelete(item?: MemoryItem) {
    const target = item ?? deleteTarget
    if (!target) return
    try {
      await deleteMemory(target.id)
      if (deleteDontAsk) localStorage.setItem('memory.deleteWithSourceSkipConfirm', '1')
      flash('ok', t('memory.deleted'))
    } catch (e) {
      flash('err', `${t('common.failed')}: ${String(e)}`)
    } finally {
      setDeleteTarget(null)
    }
  }

  const handleRefinementChanged = useCallback(async () => {
    // Invalidate both views without opening a full reader on the home page.
    await invalidateMemoryViews()
  }, [invalidateMemoryViews])

  // 记忆注入入口卡只显示已开启/已关闭：任一座椅注入 Hook 事件齐备即视为已开启，
  // 判定与「记忆注入」页共用（见 memoryAgentStatus）。
  const hookStatusByAgent = useMemo<Record<string, HookStatus | null>>(() => ({
    codex: codexHookStatus,
    claude: hookStatus,
    qoder: qoderHookStatus,
    workbuddy: workbuddyHookStatus,
    dsh: dshBridge
      ? { agent_type: 'dsh', installed: dshBridge.installed, events: dshBridge.installed && (dshBridge.features.injection ?? true) ? ['agent/pre-step'] : [] }
      : dshHookStatus,
    gemini: geminiHookStatus,
    antigravity: antigravityHookStatus,
    minimax: minimaxHookStatus,
    kimi: kimiHookStatus,
    copilot: copilotHookStatus,
    zcode: zcodeHookStatus,
  }), [codexHookStatus, hookStatus, qoderHookStatus, workbuddyHookStatus, dshBridge, dshHookStatus, geminiHookStatus, antigravityHookStatus, minimaxHookStatus, kimiHookStatus, copilotHookStatus, zcodeHookStatus])
  const injectionReadyCount = agentSources
    .filter((source) => source.supports_hooks && isInjectionReady(hookStatusByAgent[source.id] ?? null))
    .length
  const swarmClients = useMemo<HiveSwarmClient[]>(() => {
    const mcpTargetsBySource: Record<string, (keyof typeof memoryMcp)[]> = {
      codex: ['codex_cli', 'codex_desktop'],
      claude: ['claude_cli', 'claude_desktop'],
      qoder: ['qoder'],
      workbuddy: ['workbuddy'],
      minimax: ['minimax'],
      kimi: ['kimi'],
      zcode: ['zcode'],
      dsh: ['dsh'],
      gemini: ['gemini'],
      antigravity: ['antigravity'],
    }
    return agentSources.map((source) => {
      const hook = hookStatusByAgent[source.id] ?? null
      const captureReady = isCaptureReady(source, hook)
      const hookCapturing = source.supports_hooks && (hook?.events?.length ?? 0) > 0
      const scanActive = source.scan_enabled && source.transcript_roots.some((root) => root.exists)
      const captureParts: string[] = []
      if (source.id === 'dsh' && dshBridge?.installed) captureParts.push(t('memory.swarm.channelBridge'))
      else if (hookCapturing) captureParts.push('Hook')
      if (scanActive) captureParts.push(t('memory.swarm.channelScan'))
      const captureDetail = captureParts.length > 0 ? captureParts.join(' + ') : t('memory.swarm.channelOff')

      const hookInject = isInjectionReady(hook)
      const mcpReady = (mcpTargetsBySource[source.id] ?? []).some((target) => memoryMcp[target]?.installed === true)
      const distributeReady = hookInject || mcpReady
      const distributeParts: string[] = []
      if (source.id === 'dsh' && dshBridge?.installed && (dshBridge.features.injection ?? true)) {
        distributeParts.push(t('memory.swarm.channelBridge'))
      } else if (hookInject) {
        distributeParts.push(t('memory.swarm.channelHookInject'))
      }
      if (mcpReady) distributeParts.push(t('memory.swarm.channelMcp'))
      const distributeDetail = distributeParts.length > 0 ? distributeParts.join(' + ') : t('memory.swarm.channelOff')

      return {
        id: source.id,
        label: source.label,
        captureReady,
        captureDetail,
        distributeReady,
        distributeDetail,
      }
    })
  }, [agentSources, hookStatusByAgent, memoryMcp, dshBridge, t])
  // 概览卡的公共样式：主数字 text-xl，四周留白 px-4 / py-3，标题与主数字之间
  // 再用 mt-2 撑开（原本紧贴为 0px）。悬停色统一为 violet，与「待提取记忆」一致。
  const overviewCardClass = 'group rounded-lg border border-gray-200 bg-white px-4 py-3 text-left transition hover:border-violet-300 hover:bg-violet-50/40 focus:outline-none focus-visible:ring-2 focus-visible:ring-violet-500 dark:border-gray-700 dark:bg-gray-800 dark:hover:border-violet-500/60 dark:hover:bg-violet-500/10'
  const overviewLabelClass = 'text-xs text-gray-500'
  const overviewValueClass = 'mt-2 text-xl font-semibold leading-tight text-gray-800 dark:text-gray-100'
  const organizedOverviewCard = (
    <button key="organized" type="button" onClick={onOpenOrganized} className={overviewCardClass}>
      <div className="flex items-center justify-between gap-2">
        <p className={overviewLabelClass}>{t('memory.organized.title')}</p>
        <ChevronRight size={14} className="text-gray-300 transition group-hover:translate-x-0.5 group-hover:text-violet-500 dark:text-gray-400 dark:group-hover:text-violet-300" />
      </div>
      <p className={`${overviewValueClass} tabular-nums`}>{browse.total ?? '—'}</p>
    </button>
  )

  // 实时运行状态：优先展示活跃会话所属的 Agent / 来源；无法识别时回退为纯会话数。
  const activeSourceNames = (telemetryLiveStatus?.active_sources ?? []).map(sourceLabel)
  const liveRunText = telemetryLiveStatus?.active_sessions
    ? activeSourceNames.length === 0
      ? t('memory.liveRunActive', { count: telemetryLiveStatus.active_sessions })
      : telemetryLiveStatus.active_sessions === 1 && activeSourceNames.length === 1
        ? t('memory.liveRunSingle', { name: activeSourceNames[0] })
        : t('memory.liveRunMulti', { count: telemetryLiveStatus.active_sessions, names: activeSourceNames.join(t('memory.liveRunJoiner')) })
    : t('memory.liveRunIdle', { count: telemetryLiveStatus?.captured_sessions ?? 0 })

  return (
    <div className="flex h-full flex-col gap-4 overflow-y-auto bg-[var(--app-canvas)] px-[var(--app-page-gutter)] py-4">
      {/* 本地记忆与智能检索始终可用；旧语义侧车仅作为可选高级能力。 */}
      <div className="fluent-page-header flex flex-wrap items-center gap-3 rounded-xl">
        <div className="p-2 rounded-lg bg-violet-500/10 text-violet-600 dark:text-violet-400">
          <Brain size={20} />
        </div>
        <div>
          <h1 className="font-semibold text-gray-800 dark:text-gray-100">{t('memory.title')}</h1>
          <p className="text-xs text-gray-500 dark:text-gray-400">{t('memory.subtitle')}</p>
        </div>
        <div className="ml-auto flex flex-wrap items-center justify-end gap-1.5">
          {notice && (
            <span className={`text-xs px-2 py-1 rounded ${notice.kind === 'ok' ? 'bg-green-500/10 text-green-600 dark:text-green-400' : 'bg-red-500/10 text-red-600 dark:text-red-400'}`}>
              {notice.kind === 'err' ? memoryMessage(notice.text, t) : notice.text}
            </span>
          )}
          {onOpenGraph && (
            <button
              type="button"
              onClick={onOpenGraph}
              className="inline-flex items-center gap-1.5 rounded-full border border-violet-500/40 bg-violet-500/10 px-2.5 py-1 text-xs font-medium text-violet-700 transition hover:bg-violet-500/20 dark:text-violet-300"
            >
              <HoneycombIcon size={13} />
              {t('nav.memoryGraph')}
            </button>
          )}
          <span className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-xs ${telemetryLiveStatus?.active_sessions ? 'bg-sky-500/10 text-sky-700 dark:text-sky-300' : 'bg-gray-100 text-gray-600 dark:bg-gray-800 dark:text-gray-300'}`} title={t('memory.memoryStatusTitle')}><span className={`h-1.5 w-1.5 rounded-full ${telemetryLiveStatus?.active_sessions ? 'animate-pulse bg-sky-500 motion-reduce:animate-none' : 'bg-gray-400'}`} />{t('memory.liveRunLabel')}{liveRunText}</span>
          <span className="inline-flex items-center gap-1.5 rounded-full border border-emerald-500/35 px-2.5 py-1 text-xs text-emerald-700 dark:text-emerald-300" title={t('memory.memoryStatusTitle')}><Database size={13} />{t('memory.memoryStatusLocal')}</span>
          <span className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-xs ${telemetryLiveStatus?.pending_memory_sessions ? 'bg-violet-500/10 text-violet-700 dark:text-violet-300' : telemetryLiveStatus?.retrying_memory_sessions || telemetryLiveStatus?.failed_memory_sessions || telemetryLiveStatus?.failed_transcript_scans ? 'bg-amber-500/10 text-amber-700 dark:text-amber-300' : 'bg-gray-100 text-gray-600 dark:text-gray-300'}`} title={t('memory.syncStatusTitle')}><Brain size={13} />{t('memory.syncLabel')}{telemetryLiveStatus?.pending_memory_sessions ? t('memory.syncPending', { count: telemetryLiveStatus.pending_memory_sessions }) : telemetryLiveStatus?.failed_memory_sessions ? t('memory.syncFailed', { count: telemetryLiveStatus.failed_memory_sessions }) : telemetryLiveStatus?.retrying_memory_sessions ? t('memory.syncRetrying', { count: telemetryLiveStatus.retrying_memory_sessions }) : telemetryLiveStatus?.failed_transcript_scans ? t('memory.syncScanFailed', { count: telemetryLiveStatus.failed_transcript_scans }) : t('memory.syncDone')}</span>
        </div>
      </div>

      {telemetrySummary && (
        <section className="grid grid-cols-2 lg:grid-cols-5 gap-3">
          <button type="button" onClick={onOpenUsage} className={overviewCardClass}>
            <div className="flex items-center justify-between gap-2"><p className={overviewLabelClass}>{t('memory.overviewTokenUsage')}</p><ChevronRight size={14} className="text-gray-300 transition group-hover:translate-x-0.5 group-hover:text-violet-500 dark:text-gray-400 dark:group-hover:text-violet-300" /></div><p className={`${overviewValueClass} tabular-nums`} title={telemetrySummary.total_tokens.toLocaleString()}>{compactTokenCount(telemetrySummary.total_tokens)}</p>
          </button>
          {organizedOverviewCard}
          <button type="button" onClick={onOpenPending} className={overviewCardClass}>
            <div className="flex items-center justify-between gap-2"><p className={overviewLabelClass}>{t('memory.overviewPending')}</p><ChevronRight size={14} className="text-gray-300 transition group-hover:translate-x-0.5 group-hover:text-violet-500 dark:text-gray-400 dark:group-hover:text-violet-300" /></div><p className={`${overviewValueClass} tabular-nums`}>{(telemetryLiveStatus?.pending_memory_sessions ?? 0) + (telemetryLiveStatus?.retrying_memory_sessions ?? 0) + (telemetryLiveStatus?.failed_memory_sessions ?? 0)}</p>
          </button>
          <button type="button" onClick={onOpenCapture} className={overviewCardClass}>
            <div className="flex items-center justify-between gap-2"><p className={overviewLabelClass}>{t('memory.overviewCapture')}</p><ChevronRight size={14} className="text-gray-300 transition group-hover:translate-x-0.5 group-hover:text-violet-500" /></div><p className={overviewValueClass}>{ingestStatus ? (ingestStatus.enabled ? t('memory.ingestOn') : t('memory.ingestOff')) : t('memory.overviewLoading')}</p>
          </button>
          <button type="button" onClick={onOpenInjection} className={overviewCardClass}>
            <div className="flex items-center justify-between gap-2"><p className={overviewLabelClass}>{t('memory.overviewInjection')}</p><ChevronRight size={14} className="text-gray-300 transition group-hover:translate-x-0.5 group-hover:text-violet-500 dark:text-gray-400 dark:group-hover:text-violet-300" /></div><p className={overviewValueClass}>{injectionReadyCount > 0 ? t('memory.ingestOn') : t('memory.ingestOff')}</p>
          </button>
        </section>
      )}
      {!telemetrySummary && (
        <section className="grid grid-cols-2 lg:grid-cols-5 gap-3" aria-live="polite">
          {([
            ['memory.overviewTokenUsage', onOpenUsage],
            ['memory.organized.title', onOpenOrganized],
            ['memory.overviewPending', onOpenPending],
            ['memory.overviewCapture', onOpenCapture],
            ['memory.overviewInjection', onOpenInjection],
          ] as const).map(([labelKey, handler]) => {
            if (labelKey === 'memory.organized.title') return organizedOverviewCard
            return <button key={labelKey} type="button" onClick={handler} className={overviewCardClass}><div className="flex items-center justify-between gap-2"><p className={overviewLabelClass}>{t(labelKey)}</p><ChevronRight size={14} className="text-gray-300 transition group-hover:translate-x-0.5 group-hover:text-violet-500 dark:text-gray-400 dark:group-hover:text-violet-300" /></div><p className="mt-2 inline-flex items-center gap-1.5 text-xs text-gray-500 dark:text-gray-400"><Loader2 className="animate-spin motion-reduce:animate-none" size={13} />{t('memory.overviewLoading')}</p></button>
          })}
        </section>
      )}

      {(onOpenDreaming || onOpenLetter) && (
        <div className={`grid gap-3 ${onOpenDreaming && onOpenLetter ? 'xl:grid-cols-2' : ''}`}>
          {onOpenDreaming && <DreamingSummary active={active} onOpen={onOpenDreaming} />}
          {onOpenLetter && <AnnualLetterSummary active={active} onOpen={onOpenLetter} />}
        </div>
      )}
      {notice?.kind === 'err' && <ErrorRecovery error={notice.text} />}
      {ingestStatus && !ingestStatus.model_ready && (
        <div className="rounded-lg bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
          <p>{t('memory.modelMissing')}</p>
          <ErrorRecovery fallback="settings" />
        </div>
      )}

      {/* 客户端采集与记忆分发：实时蜜蜂蜂巢拓扑 + 常用沉淀操作。 */}
      <section className="order-10 rounded-xl border border-gray-200 dark:border-gray-700 bg-white dark:bg-gray-800 p-4 space-y-3">
        <div className="flex items-center gap-2">
          <Webhook size={15} className="text-violet-600 dark:text-violet-400" />
          <div className="min-w-0 flex-1">
            <h2 className="text-sm font-semibold text-gray-700 dark:text-gray-200">{t('memory.ingestTitle')}</h2>
            <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400">
              {t('memory.ingestHint')}
              {t('memory.ingestPanelLinkBefore')}
              <button type="button" onClick={onOpenCapture} className="mx-0.5 inline-flex items-center gap-0.5 font-medium text-violet-600 hover:underline dark:text-violet-300">
                {t('memory.ingestPanelLinkText')}
                <ChevronRight size={12} />
              </button>
              {t('memory.ingestPanelLinkAfter')}
            </p>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            {!ingestStatus
              ? <span className="text-xs text-gray-500">{t('memory.overviewLoading')}</span>
              : ingestStatus.enabled
              ? <span className="inline-flex items-center gap-1 text-xs text-green-600 dark:text-green-400"><CheckCircle2 size={12} />{t('memory.ingestOn')}</span>
              : <span className="inline-flex items-center gap-1 text-xs text-gray-500"><XCircle size={12} />{t('memory.ingestOff')}</span>}
            <button type="button" onClick={() => setIngestOpen((open) => !open)} aria-expanded={ingestOpen} className="inline-flex items-center rounded-md p-1 text-gray-500 hover:bg-gray-100 dark:text-gray-400 dark:hover:bg-gray-700" title={ingestOpen ? t('memory.ingestCollapse') : t('memory.ingestExpand')}>{ingestOpen ? <ChevronUp size={15} /> : <ChevronDown size={15} />}</button>
          </div>
        </div>

        {ingestOpen && (
          <div className="space-y-3 border-t border-gray-100 pt-3 dark:border-gray-700">
            <HiveSwarmTopology
              clients={swarmClients}
              liveEvents={swarmLiveEvents}
              activeSources={telemetryLiveStatus?.active_sources}
              active={active && ingestOpen}
              onOpenCapture={onOpenCapture}
              onOpenInjection={onOpenInjection}
            />

            <div className="flex flex-wrap items-center gap-2 rounded-lg border border-gray-200 bg-gray-50 px-3 py-2 dark:border-gray-700 dark:bg-gray-900/40">
              <span className={`inline-flex items-center gap-1.5 text-xs ${ingestStatus?.model_ready ? 'text-green-700 dark:text-green-400' : 'text-amber-800 dark:text-amber-300'}`}>
                {ingestStatus?.model_ready ? <CheckCircle2 size={13} /> : <XCircle size={13} />}
                {ingestStatus?.model_ready
                  ? t('memory.modelReady', { provider: ingestStatus.model_provider_id })
                  : t('memory.modelMissing')}
              </span>

              <div className="ml-auto flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  onClick={() => { void handleOrganizeConversations() }}
                  disabled={organizingConversations || ingestStatus?.manual_extraction_running || !ingestStatus?.model_ready}
                  className="inline-flex items-center gap-1.5 rounded-md bg-violet-600 px-2.5 py-1.5 text-xs font-medium text-white hover:bg-violet-500 disabled:cursor-not-allowed disabled:opacity-50"
                >
                  {organizingConversations || ingestStatus?.manual_extraction_running ? <Loader2 size={13} className="animate-spin" /> : <RefreshCw size={13} />}
                  {organizingConversations || ingestStatus?.manual_extraction_running ? t('memory.organizeConversationsWorking') : t('memory.organizeConversationsAction')}
                </button>
                {ingestStatus?.manual_extraction_running && (
                  <button
                    type="button"
                    onClick={() => { void handleCancelOrganize() }}
                    disabled={ingestStatus?.manual_extraction_cancelling}
                    className="inline-flex items-center gap-1 rounded-md border border-red-300 px-2.5 py-1.5 text-xs font-medium text-red-700 hover:bg-red-50 disabled:opacity-50 dark:border-red-700 dark:text-red-300 dark:hover:bg-red-950/40"
                  >
                    <X size={13} />
                    {ingestStatus?.manual_extraction_cancelling ? t('memory.pending.interrupting') : t('memory.pending.interrupt')}
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => { void handleImportMemoryFolder() }}
                  disabled={importingMemories || !ingestStatus?.model_ready}
                  className="inline-flex items-center gap-1.5 rounded-md border border-violet-200 bg-white px-2.5 py-1.5 text-xs font-medium text-violet-700 hover:bg-violet-50 disabled:cursor-not-allowed disabled:opacity-50 dark:border-violet-500/30 dark:bg-gray-800 dark:text-violet-300 dark:hover:bg-violet-500/10"
                >
                  {importingMemories ? <Loader2 size={13} className="animate-spin" /> : <FolderOpen size={13} />}
                  {importingMemories ? t('memory.importMemoryWorking') : t('memory.importMemoryButton')}
                </button>
              </div>

              {memoryImportResult && (
                <p className="basis-full text-xs text-green-700 dark:text-green-300" role="status">
                  {t('memory.importResult', {
                    scanned: memoryImportResult.scanned_files,
                    recognized: memoryImportResult.recognized_files,
                    imported: memoryImportResult.imported_memories,
                    skipped: memoryImportResult.skipped_files > 0 ? t('memory.importResultSkipped', { count: memoryImportResult.skipped_files }) : '',
                  })}
                </p>
              )}
            </div>
          </div>
        )}
      </section>

      <MemoryLayerCards
        customMemories={browse.customMemories}
        customStatus={browse.customStatus}
        onRetryCustom={browse.retry}
        onFlash={flash}
      />

      {/* WebDAV/S3 同步全部 L1，作用域标签保持不变。 */}
      <CloudVaultCard onSynced={() => { void loadMemoryLayers(true).catch(() => {}); void invalidateMemoryViews().catch(() => {}) }} onOpenSettings={onOpenCloudSettings} />

      {/* 可检索记忆（L1） */}
      <section className="order-20 rounded-xl border border-gray-200 dark:border-gray-700 bg-white dark:bg-gray-800 p-4 space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <h2 className="text-sm font-semibold text-gray-700 dark:text-gray-200">{t('memory.storageTitle')}</h2>
          <select
            aria-label={t('memory.domainFilterTitle')}
            value={selectedMemoryDomainId}
            disabled={memoryLoadState.domains !== 'ready'}
            onChange={(event) => { void setSelectedMemoryDomain(event.target.value) }}
            className="rounded-md border border-gray-300 bg-white px-2 py-1 text-xs text-gray-700 dark:border-gray-600 dark:bg-gray-700 dark:text-gray-200"
            title={t('memory.domainFilterTitle')}
          >
            <option value="all">{t('memory.domainAll')}</option>
            {memoryDomains.map((domain: MemoryDomainItem) => <option key={domain.id} value={domain.id}>{domain.name}</option>)}
          </select>
          <select
            aria-label={t('memory.typeFilterTitle')}
            value={selectedMemoryType}
            onChange={(event) => { void setSelectedMemoryType(event.target.value) }}
            className="rounded-md border border-gray-300 bg-white px-2 py-1 text-xs text-gray-700 dark:border-gray-600 dark:bg-gray-700 dark:text-gray-200"
            title={t('memory.typeFilterTitle')}
          >
            <option value="all">{t('memory.typeAll')}</option>
            {MEMORY_TYPE_OPTIONS.map((typeKey) => (
              <option key={typeKey} value={typeKey}>{t(`memory.type.${typeKey}`)}</option>
            ))}
          </select>
          <button
            type="button"
            onClick={() => setSelectionMode((prev) => !prev)}
            className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs font-medium ${selectionMode ? 'border-violet-400 bg-violet-50 text-violet-700 dark:border-violet-500/60 dark:bg-violet-950/40 dark:text-violet-300' : 'border-gray-300 text-gray-700 hover:bg-gray-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-700'}`}
          >
            <CheckSquare size={13} />
            {selectionMode ? t('memory.batchSelectExit') : t('memory.batchSelectToggle')}
          </button>
          <button
            type="button"
            disabled={!hasActiveFilter}
            onClick={() => { void openFilterDeleteModal() }}
            className="inline-flex items-center gap-1 rounded-md border border-red-200 px-2 py-1 text-xs font-medium text-red-700 hover:bg-red-50 disabled:cursor-not-allowed disabled:opacity-40 dark:border-red-900/70 dark:text-red-300 dark:hover:bg-red-950/30"
          >
            <Trash2 size={13} />
            {t('memory.filterDeleteButton')}
          </button>
          <div className="ml-auto flex flex-wrap items-center gap-2 text-xs text-gray-500 dark:text-gray-400">
            <span>{t('memory.total')}: <b className="text-gray-700 dark:text-gray-200">{visibleStats?.total ?? '—'}</b></span>
            <span className="text-violet-600 dark:text-violet-400">{t('memory.fact')}: {visibleStats?.facts ?? '—'}</span>
            <span className="text-amber-600 dark:text-amber-400">{t('memory.pref')}: {visibleStats?.preferences ?? '—'}</span>
            <span className="rounded bg-gray-100 px-1.5 py-0.5 text-gray-600 dark:bg-gray-700 dark:text-gray-200">{t('memory.durabilitySession')}: {visibleStats?.session_only ?? '—'}</span>
            <span className="rounded bg-sky-500/10 px-1.5 py-0.5 text-sky-700 dark:text-sky-300">{t('memory.durabilityShortTerm')}: {visibleStats?.short_term ?? '—'}</span>
            <span className="rounded bg-emerald-500/10 px-1.5 py-0.5 text-emerald-700 dark:text-emerald-300">{t('memory.durabilityLongTerm')}: {visibleStats?.long_term ?? '—'}</span>
            <button
              onClick={() => { void handleRefreshImportance() }}
              disabled={refreshingImportance || !browse.total}
              className="inline-flex items-center gap-1 rounded-md border border-gray-300 px-2 py-1 font-medium text-gray-700 hover:bg-gray-50 disabled:cursor-wait disabled:opacity-60 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-700"
              title={t('memory.importanceRefreshHint')}
            >
              <Star size={13} className={refreshingImportance ? 'animate-pulse fill-current text-amber-500' : ''} />
              {refreshingImportance ? t('memory.importanceRefreshing') : t('memory.importanceRefresh')}
            </button>
            <button
              onClick={requestResetL1}
              disabled={resettingL1}
              className="inline-flex items-center gap-1 rounded-md border border-red-200 px-2 py-1 font-medium text-red-700 hover:bg-red-50 disabled:cursor-wait disabled:opacity-60 dark:border-red-900/70 dark:text-red-300 dark:hover:bg-red-950/30"
              title={t('memory.l1ResetTitle')}
            >
              {resettingL1 ? <Loader2 size={13} className="animate-spin" /> : <Trash2 size={13} />}
              {resettingL1 ? t('memory.l1Resetting') : t('memory.l1Reset')}
            </button>
            <button
              onClick={() => { void handleRefresh() }}
              disabled={refreshing}
              className="rounded-md p-1 hover:bg-gray-100 disabled:cursor-wait disabled:opacity-60 dark:hover:bg-gray-700"
              title={refreshing ? t('memory.refreshing') : t('common.refresh')}
              aria-label={refreshing ? t('memory.refreshing') : t('common.refresh')}
            >
              <RefreshCw size={14} className={refreshing ? 'animate-spin' : ''} />
            </button>
          </div>
        </div>

        <div className="flex flex-wrap gap-x-4 gap-y-1">
          <MemorySectionStatus status={browse.inventoryStatus} onRetry={browse.retry} />
          <MemorySectionStatus status={memoryLoadState.domains} loadingLabel={t('memory.domainsLoading')} onRetry={() => { void loadMemoryDomains() }} />
          <MemorySectionStatus status={browse.importanceStatus} loadingLabel={t('memory.importanceLoading')} onRetry={browse.retry} />
          {(browse.statsStatus === 'error' || browse.totalStatus === 'error') && <MemorySectionStatus status="error" onRetry={browse.retry} />}
        </div>

        {/* 语义检索：检索对象就是本区块的可检索记忆（含 L0 对话回退）。 */}
        <div className="flex flex-wrap gap-2">
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && handleSearch()}
            placeholder={t('memory.searchPlaceholder')}
            className="flex-1 rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-700 px-2.5 py-1.5 text-sm text-gray-800 dark:text-gray-100 focus:outline-none focus:ring-1 focus:ring-violet-500"
          />
          <select
            aria-label={t('memory.searchResultLimit')}
            value={topK}
            onChange={(e) => setTopK(Number(e.target.value))}
            className="rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-700 px-2 py-1.5 text-sm text-gray-800 dark:text-gray-100 focus:outline-none"
          >
            {[...new Set([5, 10, 20, topK])].sort((a, b) => a - b).map((n) => <option key={n} value={n}>{n}</option>)}
          </select>
          <button
            onClick={handleSearch}
            disabled={loading || !domainFilterReady || !query.trim()}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-sm font-medium"
          >
            {loading ? <Loader2 size={15} className="animate-spin" /> : <Search size={15} />}
            {t('memory.search')}
          </button>
          <button type="button" onClick={() => setRecallInspector({})}
            className="inline-flex items-center rounded-md border border-gray-300 bg-white px-3 py-1.5 text-sm text-gray-700 hover:bg-gray-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 dark:border-gray-600 dark:bg-gray-700 dark:text-gray-200 dark:hover:bg-gray-600">
            {t('memory.recallTrace.history')}
          </button>
        </div>
        {lastSearchRetrieval && !loading && (
          <div className="space-y-1 text-xs text-gray-600 dark:text-gray-300">
            <p role="status" aria-live="polite">{t(`memory.${retrievalStatusKey(lastSearchRetrieval)}`)}</p>
            <details>
              <summary className="w-fit cursor-pointer rounded focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2">{t('memory.retrievalDetails')}</summary>
              <div className="mt-1 flex flex-wrap gap-x-4 gap-y-1">
                <span>{t('memory.retrievalCandidates', { semantic: lastSearchRetrieval.semantic_candidates ?? 0, keyword: lastSearchRetrieval.local_keyword_candidates ?? 0, selected: visibleSearchResults.length })}</span>
                {lastSearchRetrieval.timings_ms && <span>{t('memory.retrievalElapsed', { ms: lastSearchRetrieval.timings_ms.total })}</span>}
                {lastSearchRetrieval.index?.total != null && <span>{t('memory.retrievalIndex', { cached: lastSearchRetrieval.index.cached ?? 0, total: lastSearchRetrieval.index.total })}</span>}
              </div>
            </details>
            {lastSearchRetrieval.trace_status === 'saved' && lastSearchRetrieval.request_id
              ? <button type="button" onClick={() => setRecallInspector({ requestId: lastSearchRetrieval.request_id })}
                  className="rounded font-medium text-blue-700 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 dark:text-sky-300">
                  {t('memory.recallTrace.open')}
                </button>
              : lastSearchRetrieval.trace_status === 'unavailable' && <p>{t('memory.recallTrace.unavailable')}</p>}
          </div>
        )}
        {!loading && <CurrentMemoryEvidence access={lastSearchEvidenceAccess} requestId={lastSearchRetrieval?.request_id}
          memories={visibleSearchResults} query={lastSearchQuery} active={active} />}
        {visibleSearchResults.length > 0 && (
          <div className="space-y-1.5">
            <p className="text-xs text-gray-500 dark:text-gray-400">
              {t('memory.resultsFor')}「{lastSearchQuery}」
            </p>
            {visibleSearchResults.map((m, i) => (
              <div key={m.id} className="rounded-md bg-gray-50 dark:bg-gray-700/50 border border-gray-200 dark:border-gray-600 px-3 py-2">
                <div className="flex flex-wrap items-center gap-2 mb-1">
                  <span className="text-xs font-mono text-gray-500">#{i + 1}</span>
                  {m.score != null && (
                    <span className="text-xs font-mono text-amber-600 dark:text-amber-400">score {Number(m.score).toFixed(3)}</span>
                  )}
                  {m.memory_type && <span className="text-xs px-1.5 rounded bg-violet-500/10 text-violet-600 dark:text-violet-400">{t(`memory.type.${m.memory_type}`, { defaultValue: m.memory_type })}</span>}
                  {(m.domains ?? []).map((domain) => <span key={domain.id} className="text-xs px-1.5 rounded bg-indigo-500/10 text-indigo-700 dark:text-indigo-300" title={domain.description || domain.name}>{domain.name}</span>)}
                  {m.durability && <span className={`text-xs px-1.5 rounded ${m.durability === 'long_term' ? 'bg-emerald-500/10 text-emerald-700 dark:text-emerald-300' : m.durability === 'short_term' ? 'bg-sky-500/10 text-sky-700 dark:text-sky-300' : 'bg-gray-200 text-gray-600 dark:bg-gray-600 dark:text-gray-200'}`}>{t(`memory.durability${m.durability === 'long_term' ? 'LongTerm' : m.durability === 'short_term' ? 'ShortTerm' : 'Session'}`)}</span>}
                  {m.retrieval_source === 'conversation' && <span className="text-xs px-1.5 rounded bg-emerald-500/10 text-emerald-700 dark:text-emerald-300">{t('memory.searchSourceConversation')}</span>}
                  {m.retrieval_source === 'memory' && <span className="text-xs px-1.5 rounded bg-sky-500/10 text-sky-700 dark:text-sky-300">{t('memory.searchSourceMemory')}</span>}
                  {(m.last_update_at || m.occurred_at) && <span className="text-xs text-gray-500">{localTime(m.last_update_at || m.occurred_at || '')}</span>}
                </div>
                <p className="text-sm text-gray-700 dark:text-gray-200 whitespace-pre-wrap break-all">{m.memory}</p>
              </div>
            ))}
          </div>
        )}
        {visibleSearchResults.length === 0 && lastSearchQuery && lastSearchRetrieval && !loading && (
          <p className="text-sm text-gray-500 text-center py-4">{t('memory.noResults')}</p>
        )}

        {selectionMode && (
          <div className="flex flex-wrap items-center gap-2 rounded-lg border border-violet-200 bg-violet-50/70 px-3 py-2 text-xs dark:border-violet-800/70 dark:bg-violet-950/30">
            <span className="font-medium text-violet-800 dark:text-violet-200">
              {t('memory.batchSelectedCount', { count: selectedIds.size })}
            </span>
            <button
              type="button"
              onClick={handleSelectAllLoaded}
              disabled={visibleMemories.length === 0}
              className="rounded border border-violet-300 bg-white px-2 py-0.5 text-violet-700 hover:bg-violet-100 disabled:opacity-50 dark:border-violet-700 dark:bg-gray-800 dark:text-violet-300"
            >
              {t('memory.batchSelectAllLoaded')}
            </button>
            <button
              type="button"
              onClick={() => setSelectedIds(new Set())}
              disabled={selectedIds.size === 0}
              className="rounded border border-gray-300 bg-white px-2 py-0.5 text-gray-700 hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-200"
            >
              {t('memory.batchClearSelection')}
            </button>
            <button
              type="button"
              disabled={selectedIds.size === 0}
              onClick={() => setBatchDeleteConfirmOpen(true)}
              className="ml-auto inline-flex items-center gap-1 rounded bg-red-600 px-2.5 py-1 font-medium text-white hover:bg-red-500 disabled:opacity-50"
            >
              <Trash2 size={12} />
              {t('memory.batchDeleteSelected', { count: selectedIds.size })}
            </button>
          </div>
        )}

        {visibleMemories.length > 0 ? (
          <VirtualList items={visibleMemories} getKey={memoryKey} active={active}
            className="max-h-[420px] pr-1" estimateHeight={140} gap={6}
            onNearEnd={browse.hasMore && browse.inventoryStatus === 'ready' ? browse.loadMore : undefined}
            resetKey={`${selectedMemoryDomainId}:${selectedMemoryType}`} aria-label={t('memory.storageTitle')}
            renderItem={(m) => <MemoryItemCard memory={m} ranking={browse.importance[m.id]} pinDisabled={refreshingImportance || browse.importanceStatus !== 'ready'} onPin={handlePinMemory} onEdit={openEdit} onDelete={handleDelete} selectable={selectionMode} selected={selectedIds.has(m.id)} onToggleSelect={handleToggleSelect} />} />
        ) : inventoryReady && (
          <p className="text-sm text-gray-500 dark:text-gray-400 text-center py-6">{hasActiveFilter ? t('memory.filteredEmpty') : t('memory.empty')}</p>
        )}
        {browse.hasMore && <button type="button" onClick={browse.loadMore} disabled={browse.inventoryStatus !== 'ready'} className="rounded border px-3 py-1 text-xs disabled:opacity-50">{t('common.loadMore')}</button>}

        <MemoryRefinementPanel
          domains={memoryDomains}
          onChanged={handleRefinementChanged}
        />
      </section>

      {recallInspector && <MemoryRecallInspector
        initialRequestId={recallInspector.requestId}
        evidenceAccess={lastSearchEvidenceAccess}
        onClose={() => setRecallInspector(null)}
        onRerun={handleTraceRerun}
      />}

      {/* 编辑弹窗 */}
      {editing && (
        <Modal labelledBy="memory-edit-title" onClose={() => setEditing(null)}>
          <div className="w-full max-w-md rounded-xl bg-white dark:bg-gray-800 border border-gray-200 dark:border-gray-700 p-4 space-y-3">
            <div className="flex items-center justify-between">
              <h3 id="memory-edit-title" className="text-sm font-semibold text-gray-800 dark:text-gray-100">{t('memory.editTitle')}</h3>
              <button onClick={() => setEditing(null)} className="p-1 rounded hover:bg-gray-100 dark:hover:bg-gray-700 text-gray-500">
                <X size={15} />
              </button>
            </div>
            <textarea
              data-autofocus
              value={editContent}
              onChange={(e) => setEditContent(e.target.value)}
              rows={4}
              className="w-full rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-700 px-2.5 py-2 text-sm text-gray-800 dark:text-gray-100 focus:outline-none focus:ring-1 focus:ring-violet-500"
            />
            <div className="flex justify-end gap-2">
              <button onClick={() => setEditing(null)} className="px-3 py-1.5 rounded-md border border-gray-300 dark:border-gray-600 text-sm text-gray-600 dark:text-gray-300 hover:bg-gray-50 dark:hover:bg-gray-700">
                {t('common.cancel')}
              </button>
              <button onClick={handleSaveEdit} className="px-3 py-1.5 rounded-md bg-violet-600 hover:bg-violet-500 text-white text-sm font-medium">
                {t('common.save')}
              </button>
            </div>
          </div>
        </Modal>
      )}

      {/* L1 重新提取确认：保留 L0 与使用量，只重建派生层。 */}
      {resetL1ConfirmOpen && (
        <Modal labelledBy="memory-l1-reset-title" busy={resettingL1} dismissOnBackdrop onClose={() => setResetL1ConfirmOpen(false)}>
          <div className="w-full max-w-md space-y-3 rounded-xl border border-gray-200 bg-white p-4 dark:border-gray-700 dark:bg-gray-800">
            <div className="flex items-center gap-2"><RefreshCw size={18} className="text-violet-600 dark:text-violet-300" /><h3 id="memory-l1-reset-title" className="text-sm font-semibold text-gray-800 dark:text-gray-100">{t('memory.l1ResetConfirmTitle')}</h3></div>
            <p className="text-sm leading-6 text-gray-600 dark:text-gray-300">{t('memory.l1ResetConfirmDesc')}</p>
            <p className="text-xs leading-5 text-violet-700 dark:text-violet-300">{t('memory.l1ResetConfirmHint')}</p>
            <div className="flex justify-end gap-2"><button onClick={() => setResetL1ConfirmOpen(false)} disabled={resettingL1} className="rounded-md border border-gray-300 px-3 py-1.5 text-sm text-gray-600 hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-300 dark:hover:bg-gray-700">{t('common.cancel')}</button><button onClick={() => { void confirmResetL1() }} disabled={resettingL1} className="inline-flex items-center gap-1 rounded-md bg-violet-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-violet-500 disabled:opacity-50">{resettingL1 ? <Loader2 size={14} className="animate-spin" /> : <RefreshCw size={14} />}{resettingL1 ? t('memory.l1Resetting') : t('memory.l1ResetRun')}</button></div>
          </div>
        </Modal>
      )}

      {batchDeleteConfirmOpen && (
        <Modal labelledBy="memory-batch-delete-title" busy={batchDeleting} dismissOnBackdrop onClose={() => setBatchDeleteConfirmOpen(false)}>
          <div className="w-full max-w-md rounded-xl border border-gray-200 bg-white p-4 space-y-3 dark:border-gray-700 dark:bg-gray-800">
            <div className="flex items-center gap-2">
              <Trash2 size={18} className="text-red-500" />
              <h3 id="memory-batch-delete-title" className="text-sm font-semibold text-gray-800 dark:text-gray-100">{t('memory.batchDeleteConfirmTitle')}</h3>
            </div>
            <p className="text-sm leading-6 text-gray-600 dark:text-gray-300">{t('memory.batchDeleteConfirmDesc', { count: selectedIds.size })}</p>
            <p className="text-xs text-amber-600 dark:text-amber-400">{t('memory.filterDeleteSyncHint')}</p>
            <div className="flex justify-end gap-2">
              <button type="button" onClick={() => setBatchDeleteConfirmOpen(false)} disabled={batchDeleting} className="rounded-md border border-gray-300 px-3 py-1.5 text-sm text-gray-600 hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-300 dark:hover:bg-gray-700">{t('common.cancel')}</button>
              <button type="button" onClick={() => { void confirmBatchDelete() }} disabled={batchDeleting} className="inline-flex items-center gap-1 rounded-md bg-red-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-red-500 disabled:opacity-50">
                {batchDeleting && <Loader2 size={14} className="animate-spin" />}
                {t('memory.batchDeleteSelected', { count: selectedIds.size })}
              </button>
            </div>
          </div>
        </Modal>
      )}

      {filterDeleteOpen && (
        <Modal labelledBy="memory-filter-delete-title" busy={filterDeleting} dismissOnBackdrop onClose={() => setFilterDeleteOpen(false)}>
          <div className="w-full max-w-md rounded-xl border border-gray-200 bg-white p-4 space-y-3 dark:border-gray-700 dark:bg-gray-800">
            <div className="flex items-center gap-2">
              <Trash2 size={18} className="text-red-500" />
              <h3 id="memory-filter-delete-title" className="text-sm font-semibold text-gray-800 dark:text-gray-100">{t('memory.filterDeleteTitle')}</h3>
            </div>
            <p className="text-xs font-medium text-violet-700 dark:text-violet-300">{t('memory.filterDeleteFilterSummary', { summary: activeFilterSummary })}</p>
            {filterDeleteLoading ? (
              <p className="inline-flex items-center gap-2 text-sm text-gray-500"><Loader2 size={14} className="animate-spin" />{t('memory.filterDeletePreviewLoading')}</p>
            ) : filterDeletePreview && (
              <div className="space-y-2 text-sm text-gray-700 dark:text-gray-200">
                <p>{t('memory.filterDeleteAutoCount', { count: filterDeletePreview.auto_count })}</p>
                <p>{t('memory.filterDeleteUserCount', { count: filterDeletePreview.user_defined_count })}</p>
                {filterDeletePreview.plaza_excluded_count > 0 && (
                  <p className="text-xs text-amber-700 dark:text-amber-300">{t('memory.filterDeletePlazaNote', { count: filterDeletePreview.plaza_excluded_count })}</p>
                )}
                {filterDeletePreview.user_defined_count > 0 && (
                  <label className="flex items-center gap-2 text-xs text-gray-600 dark:text-gray-300 select-none">
                    <input
                      type="checkbox"
                      checked={filterDeleteIncludeUser}
                      onChange={(event) => setFilterDeleteIncludeUser(event.target.checked)}
                      className="rounded border-gray-300 dark:border-gray-600"
                    />
                    {t('memory.filterDeleteIncludeUser')}
                  </label>
                )}
                <p className="text-xs text-amber-600 dark:text-amber-400">{t('memory.filterDeleteSyncHint')}</p>
              </div>
            )}
            <div className="flex justify-end gap-2">
              <button type="button" onClick={() => setFilterDeleteOpen(false)} disabled={filterDeleting} className="rounded-md border border-gray-300 px-3 py-1.5 text-sm text-gray-600 hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-300 dark:hover:bg-gray-700">{t('common.cancel')}</button>
              <button
                type="button"
                onClick={() => { void confirmFilterDelete() }}
                disabled={filterDeleting || filterDeleteLoading || !filterDeletePreview || (filterDeleteIncludeUser ? filterDeletePreview.total_matched : filterDeletePreview.auto_count) === 0}
                className="inline-flex items-center gap-1 rounded-md bg-red-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-red-500 disabled:opacity-50"
              >
                {filterDeleting && <Loader2 size={14} className="animate-spin" />}
                {t('memory.filterDeleteConfirmBtn', { count: filterDeletePreview ? (filterDeleteIncludeUser ? filterDeletePreview.total_matched : filterDeletePreview.auto_count) : 0 })}
              </button>
            </div>
          </div>
        </Modal>
      )}

      {/* 删除确认弹窗 */}
      {deleteTarget && (
        <Modal labelledBy="memory-delete-title" dismissOnBackdrop onClose={() => setDeleteTarget(null)}>
          <div className="w-full max-w-sm rounded-xl bg-white dark:bg-gray-800 border border-gray-200 dark:border-gray-700 p-4 space-y-3">
            <div className="flex items-center gap-2">
              <Trash2 size={18} className="text-red-500" />
              <h3 id="memory-delete-title" className="text-sm font-semibold text-gray-800 dark:text-gray-100">{t('memory.deleteConfirm')}</h3>
            </div>
            <p className="text-sm text-gray-600 dark:text-gray-300 line-clamp-3 break-all">{deleteTarget.memory}</p>
            <p className="text-xs text-amber-600 dark:text-amber-400">{t('memory.deleteGlobalHint')}</p>
            <label className="flex items-center gap-2 text-xs text-gray-500 dark:text-gray-400 select-none">
              <input
                type="checkbox"
                checked={deleteDontAsk}
                onChange={(event) => setDeleteDontAsk(event.target.checked)}
                className="rounded border-gray-300 dark:border-gray-600"
              />
              {t('memory.deleteDontAsk')}
            </label>
            <div className="flex justify-end gap-2">
              <button data-autofocus onClick={() => setDeleteTarget(null)} className="px-3 py-1.5 rounded-md border border-gray-300 dark:border-gray-600 text-sm text-gray-600 dark:text-gray-300 hover:bg-gray-50 dark:hover:bg-gray-700">
                {t('common.cancel')}
              </button>
              <button onClick={() => { void confirmDelete() }} className="px-3 py-1.5 rounded-md bg-red-600 hover:bg-red-500 text-white text-sm font-medium">
                {t('common.delete')}
              </button>
            </div>
          </div>
        </Modal>
      )}
    </div>
  )
})
