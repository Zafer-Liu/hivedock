import { create } from 'zustand'
import { useShallow } from 'zustand/react/shallow'
import { invoke } from '@tauri-apps/api/core'
import type { BatchDeleteResult, FilterDeletePreview, HookAgentType, HookStatus, IngestStatus, L1ResetResult, MemoryConversationDetail, MemoryDomainItem, MemoryImportance, MemoryImportanceSummary, MemoryImportResult, MemoryItem, MemoryLayerDocument, MemoryLayerRunResult, OrganizeConversationsResult, PendingMemorySession } from '../types/memory'
import type { MemoryRetrievalDiagnostics, MemoryRetrievalResponse, MemoryRetrievalRouting } from '../types/memory'
import type { EvidenceAccess } from '../types/memoryEvidence'
import type { AgentSourceInfo } from '../types/agentSources'
import type { MemoryInjectionLog, MemoryInjectionStats } from '../types/memoryInjection'

import { jsonEqual } from '../lib/stateEquality'
import { useTelemetryStore } from './telemetryStore'
import { timeStartupPhase } from '../lib/startupPerformance'

export type MemoryLoadStatus = 'idle' | 'loading' | 'ready' | 'error'

const MEMORY_PAGE_LIMIT = 500
const IMPORTANCE_BATCH_LIMIT = 400
const MEMORY_INVENTORY_CHANGED_PREFIX = 'MEMORY_INVENTORY_CHANGED:'
const MEMORY_INVENTORY_RESTART_LIMIT = 2
interface MemoryPageCursor {
  user_defined: boolean
  updated_at: string
  id: string
  revision: string
}
interface MemoryPage {
  items: MemoryItem[]
  next_cursor: MemoryPageCursor | null
}

interface MemoryLoadState {
  inventory: MemoryLoadStatus
  domains: MemoryLoadStatus
  importance: MemoryLoadStatus
  l2: MemoryLoadStatus
  l3: MemoryLoadStatus
}

/** Share reads, but queue a new snapshot if a write invalidates an active read. */
function createMemoryRequest<T>(load: (isCurrent: () => boolean) => Promise<T>) {
  let revision = 0
  let pending: Promise<T> | null = null
  return {
    invalidate() { revision += 1 },
    run(refresh = false): Promise<T> {
      if (pending) {
        if (refresh) revision += 1
        return pending
      }
      revision += 1
      pending = Promise.resolve().then(async () => {
        for (;;) {
          const observed = revision
          const isCurrent = () => observed === revision
          try {
            const result = await load(isCurrent)
            if (isCurrent()) {
              // Clear in the same turn as the revision check so a late force
              // cannot join an already-finished snapshot before finally runs.
              pending = null
              return result
            }
          } catch (error) {
            if (isCurrent()) {
              pending = null
              throw error
            }
          }
        }
      })
      return pending
    },
  }
}

function withMemoryDomains(memories: MemoryItem[], domains: MemoryDomainItem[], links: Record<string, string[]>) {
  const index = new Map(domains.map((domain) => [domain.id, domain]))
  const enriched = memories.map((memory) => {
    const attached = (links[memory.id] ?? []).map((id) => index.get(id)).filter((domain): domain is MemoryDomainItem => Boolean(domain))
    return jsonEqual(memory.domains ?? [], attached) ? memory : { ...memory, domains: attached }
  })
  return enriched.every((memory, position) => memory === memories[position]) ? memories : enriched
}

function retrievalMemories(response: MemoryRetrievalResponse, memoryDomains: MemoryDomainItem[]): MemoryItem[] {
  const domains = new Map(memoryDomains.map((domain) => [domain.id, domain]))
  return response.memories.map((hit, index) => ({
    id: hit.id,
    memory: hit.content,
    memory_type: hit.type,
    durability: hit.durability,
    user_defined: hit.user_defined,
    pinned: hit.pinned,
    priority_tier: hit.priority_tier,
    last_update_at: hit.updated_at,
    event_time: hit.event_time,
    source_agent: hit.source_agent ?? undefined,
    session_id: hit.session_id ?? undefined,
    score: hit.score ?? hit.fused_score,
    semantic_score: hit.semantic_score,
    keyword_score: hit.keyword_score,
    fused_score: hit.fused_score,
    semantic_rank: hit.semantic_rank,
    keyword_rank: hit.keyword_rank,
    rank: hit.rank ?? index + 1,
    source: hit.source,
    retrieval_source: hit.source === 'conversation' ? 'conversation' : 'local',
    retrieval_method: hit.source === 'semantic+keyword' ? 'hybrid' : hit.source === 'semantic' ? 'semantic' : 'keyword',
    domains: (hit.domains ?? []).map((id) => domains.get(id) ?? { id, name: id, description: '', memory_count: 0 }),
  }))
}

interface MemoryStore {
  /** Claude Code hook 安装状态（自动沉淀） */
  hookStatus: HookStatus | null
  /** Qoder Hook 安装状态（自动沉淀） */
  qoderHookStatus: HookStatus | null
  /** Codex Hook 安装状态（自动沉淀） */
  codexHookStatus: HookStatus | null
  /** WorkBuddy Hook 安装状态（自动沉淀） */
  workbuddyHookStatus: HookStatus | null
  /** DeepSeek Harness 注入插件状态（pre-step 注入，语义同 Hook） */
  dshHookStatus: HookStatus | null
  /** Gemini CLI Hook 安装状态（SessionStart / BeforeAgent） */
  geminiHookStatus: HookStatus | null
  /** Antigravity Hook 安装状态（SessionStart / PreInvocation） */
  antigravityHookStatus: HookStatus | null
  /** MiniMax Code Hook 安装状态（数据目录 hooks.json） */
  minimaxHookStatus: HookStatus | null
  /** Kimi Hook 安装状态（托管插件清单交付） */
  kimiHookStatus: HookStatus | null
  /** GitHub Copilot Hook 安装状态（个人 Hook 文件） */
  copilotHookStatus: HookStatus | null
  /** ZCode Hook 安装状态（cli/config.json 的 hooks） */
  zcodeHookStatus: HookStatus | null
  /** 沉淀管道状态 */
  ingestStatus: IngestStatus | null
  memoryInjectionLogs: MemoryInjectionLog[]
  memoryInjectionStats: MemoryInjectionStats[]
  agentSources: AgentSourceInfo[]
  l2Documents: MemoryLayerDocument[]
  l3Documents: MemoryLayerDocument[]
  inventoryRevision: number
  importanceRevision: number
  invalidateMemoryViews: () => Promise<void>
  retainFullInventory: (revalidate?: boolean) => () => void
  /** Every SQLite page is loaded; optional enrichment may still be pending. */
  memoryCacheReady: boolean
  memoryLoadState: MemoryLoadState
  memories: MemoryItem[]
  memoryDomains: MemoryDomainItem[]
  selectedMemoryDomainId: string
  selectedMemoryType: string
  lastSearchResults: MemoryItem[]
  lastSearchQuery: string
  lastSearchRetrieval: (MemoryRetrievalDiagnostics & { routing?: MemoryRetrievalRouting }) | null
  /** Ephemeral source capability; never persisted with query history. */
  lastSearchEvidenceAccess: EvidenceAccess | null
  importance: Record<string, MemoryImportance>
  loading: boolean
  checkIngest: (options?: { hooks?: boolean }) => Promise<void>
  checkHookStatuses: () => Promise<void>
  installHook: (agentType?: HookAgentType) => Promise<void>
  uninstallHook: (agentType?: HookAgentType) => Promise<void>
  setIngestEnabled: (on: boolean) => Promise<void>
  organizeConversations: () => Promise<OrganizeConversationsResult>
  cancelOrganize: () => Promise<boolean>
  loadPendingSessions: (limit?: number) => Promise<PendingMemorySession[]>
  loadConversationDetail: (eventKey: string) => Promise<MemoryConversationDetail>
  organizeSession: (eventKey: string) => Promise<OrganizeConversationsResult>
  importMemoryFolder: (folder: string) => Promise<MemoryImportResult>
  loadMemoryInjectionLogs: () => Promise<void>
  loadInjectionStats: () => Promise<void>
  loadAgentSources: () => Promise<void>
  setAgentSourceOverride: (id: string, transcriptRoots?: string[] | null, configHome?: string | null) => Promise<AgentSourceInfo>
  setAgentSourceScanEnabled: (id: string, enabled: boolean) => Promise<AgentSourceInfo>
  loadMemoryLayers: (force?: boolean) => Promise<void>
  consolidateShortTermMemory: () => Promise<MemoryLayerRunResult>
  draftLongTermProfile: () => Promise<MemoryLayerRunResult>
  publishLongTermProfile: (documentId: string, content?: string) => Promise<MemoryLayerDocument>
  /** 手动编辑已发布的层级记忆文档（L2 工作记忆 / L3 Profile）：保存即覆盖当前发布版并立刻生效。 */
  updatePublishedMemoryDocument: (documentId: string, content: string) => Promise<MemoryLayerDocument>
  deleteLongTermProfileDraft: (documentId: string) => Promise<void>
  /** 用户手动添加自定义长期记忆：只有用户能删改；scope 指定归属 L2/L3，两层相互独立。 */
  addUserMemory: (content: string, memoryType: string, scope: 'l2' | 'l3') => Promise<MemoryItem>
  search: (query: string, topK: number) => Promise<MemoryItem[]>
  applyRecallResponse: (response: MemoryRetrievalResponse) => void
  listMemories: (force?: boolean) => Promise<void>
  loadMemoryDomains: (force?: boolean) => Promise<MemoryDomainItem[]>
  setSelectedMemoryDomain: (domainId: string) => Promise<void>
  setSelectedMemoryType: (memoryType: string) => Promise<void>
  resetL1ForReextraction: () => Promise<L1ResetResult>
  updateMemory: (id: string, content: string) => Promise<void>
  deleteMemory: (id: string) => Promise<void>
  deleteMemoriesBatch: (ids: string[]) => Promise<BatchDeleteResult>
  previewFilterDelete: (domainId: string, memoryType: string) => Promise<FilterDeletePreview>
  deleteMemoriesByFilter: (domainId: string, memoryType: string, includeUserDefined: boolean) => Promise<BatchDeleteResult>
  refreshImportance: () => Promise<MemoryImportanceSummary>
  setMemoryPinned: (memoryId: string, pinned: boolean) => Promise<MemoryImportanceSummary>
}

export const useMemoryStore = create<MemoryStore>((set, get) => {
  let fullReaders = 0
  let hookRequest = 0
  let ingestRequest = 0
  let sourceRequest = 0
  const setLoadState = (patch: Partial<MemoryLoadState>) => set((state) => ({
    memoryLoadState: { ...state.memoryLoadState, ...patch },
  }))
  const domainsRequest = createMemoryRequest(async (isCurrent) => {
    setLoadState({ domains: 'loading' })
    try {
      const domains = await timeStartupPhase('memory_domains', () => invoke<MemoryDomainItem[]>('memory_domain_list'))
      if (isCurrent()) {
        set((state) => ({
          memoryDomains: jsonEqual(state.memoryDomains, domains) ? state.memoryDomains : domains,
          memoryLoadState: { ...state.memoryLoadState, domains: 'ready' },
        }))
      }
      return domains
    } catch {
      if (isCurrent()) setLoadState({ domains: 'error' })
      return get().memoryDomains
    }
  })
  const createLayerRequest = (layer: 'l2' | 'l3') => createMemoryRequest(async (isCurrent) => {
    setLoadState({ [layer]: 'loading' })
    try {
      const documents = await timeStartupPhase(layer === 'l2' ? 'memory_l2' : 'memory_l3', () =>
        invoke<MemoryLayerDocument[]>('memory_layer_documents', { layer }))
      if (isCurrent()) set((state) => ({
        ...(layer === 'l2' ? { l2Documents: documents } : { l3Documents: documents }),
        memoryLoadState: { ...state.memoryLoadState, [layer]: 'ready' },
      }))
    } catch (error) {
      if (isCurrent()) setLoadState({ [layer]: 'error' })
      throw error
    }
  })
  const l2Request = createLayerRequest('l2')
  const l3Request = createLayerRequest('l3')
  let searchRevision = 0
  let activeSearch: number | null = null
  let mutationLoads = 0
  let lastSearchLimit = 10
  const syncLoading = () => set({ loading: activeSearch !== null || mutationLoads > 0 })
  const invalidateSearch = () => {
    searchRevision += 1
    activeSearch = null
    set({ lastSearchEvidenceAccess: null })
    syncLoading()
  }
  const runSearch = async (query: string, topK: number, isCurrent = () => true): Promise<MemoryItem[]> => {
    if (!isCurrent()) return []
    const revision = ++searchRevision
    const domainId = get().selectedMemoryDomainId
    const memoryType = get().selectedMemoryType
    const current = () => revision === searchRevision && isCurrent() && get().selectedMemoryDomainId === domainId && get().selectedMemoryType === memoryType
    lastSearchLimit = topK
    activeSearch = revision
    set({ loading: true, lastSearchQuery: query, lastSearchResults: [], lastSearchRetrieval: null, lastSearchEvidenceAccess: null })
    try {
      if (!query.trim()) return []
      // A selected domain must still exist; never widen an invalid selection
      // or a failed semantic request to the entire library.
      if (domainId !== 'all' && !get().memoryDomains.some((domain) => domain.id === domainId)) return []
      const response = await invoke<MemoryRetrievalResponse>('memory_retrieval_search', {
        arguments: {
          query,
          limit: topK,
          domain_mode: domainId === 'all' ? 'off' : 'manual',
          ...(domainId === 'all' ? {} : { domains: [domainId] }),
          ...(memoryType === 'all' ? {} : { memory_types: [memoryType] }),
        },
      })
      if (!current()) return []
      const results = retrievalMemories(response, get().memoryDomains)
      set({ lastSearchResults: results, lastSearchRetrieval: { ...response.retrieval, routing: response.routing }, lastSearchEvidenceAccess: response.evidence_access ?? null })
      return results
    } catch (error) {
      if (!current()) return []
      throw error
    } finally {
      // An obsolete request never owns the current request's spinner.
      if (activeSearch === revision) {
        activeSearch = null
        syncLoading()
      }
    }
  }
  const fullImportanceRequest = createMemoryRequest(async (isCurrent) => {
    const memories = get().memories
    const current = () => isCurrent() && fullReaders > 0 && get().memoryCacheReady && get().memories === memories
    if (!current()) return
    setLoadState({ importance: 'loading' })
    try {
      await timeStartupPhase('memory_importance', async () => {
        const importance: Record<string, MemoryImportance> = {}
        for (let offset = 0; offset < memories.length; offset += IMPORTANCE_BATCH_LIMIT) {
          if (!current()) return
          const records = await invoke<MemoryImportance[]>('memory_importance_list', {
            memoryIds: memories.slice(offset, offset + IMPORTANCE_BATCH_LIMIT).map((memory) => memory.id),
          })
          for (const record of records) importance[record.memory_id] = record
        }
        if (current()) set((state) => ({ importance,
          memoryLoadState: { ...state.memoryLoadState, importance: 'ready' } }))
      })
    } catch (error) {
      if (current()) setLoadState({ importance: 'error' })
      throw error
    }
  })
  const invalidateRanks = async () => {
    invalidateSearch()
    const revision = searchRevision
    set((state) => ({ importanceRevision: state.importanceRevision + 1 }))
    if (fullReaders) await fullImportanceRequest.run(true)
    if (revision === searchRevision && get().lastSearchQuery.trim()) {
      await runSearch(get().lastSearchQuery, lastSearchLimit).catch(() => [])
    }
  }
  // A slow score calculation on one page must not finish after a newer pin
  // from another page and publish its old score. A rejected write releases the queue.
  let rankingWrites = Promise.resolve()
  const queueRanking = (task: () => Promise<MemoryImportanceSummary>) => {
    const result = rankingWrites.then(task)
    rankingWrites = result.then(() => {}, () => {})
    return result
  }
  const recalculateImportance = async () => {
    let summary: MemoryImportanceSummary
    try {
      summary = await invoke<MemoryImportanceSummary>('memory_importance_refresh')
    } catch (error) {
      // A pin may already be committed; don't hide the original scoring error.
      await invalidateRanks().catch(() => {})
      throw error
    }
    await invalidateRanks()
    return summary
  }
  const inventoryRequest = createMemoryRequest(async (isCurrent) => {
    // Only the graph and organized list lease a full snapshot. A hidden page
    // finishes at most the current IPC; it cannot initiate the next page.
    let abandoned = false
    const current = () => fullReaders > 0 && isCurrent() && !abandoned
    if (!current()) return
    setLoadState({ inventory: 'loading', importance: 'loading' })
    const inventory = timeStartupPhase('memory_l1', async () => {
      const items = new Map<string, MemoryItem>()
      let cursor: MemoryPageCursor | null = null
      let restarts = 0
      for (;;) {
        if (!current()) return []
        let page: MemoryPage
        try {
          page = await invoke<MemoryPage>('local_memory_page', { cursor, limit: MEMORY_PAGE_LIMIT })
        } catch (error) {
          if (!current()) return []
          const message = error instanceof Error ? error.message : String(error)
          if (!message.startsWith(MEMORY_INVENTORY_CHANGED_PREFIX) || restarts >= MEMORY_INVENTORY_RESTART_LIMIT) throw error
          // Count retries on the shared traversal, so coalesced public callers
          // restart at most twice instead of each starting another read.
          restarts += 1
          cursor = null
          items.clear()
          continue
        }
        if (!current()) return []
        for (const item of page.items) items.set(item.id, {
          ...item, retrieval_source: 'local', retrieval_method: 'local',
        })
        if (!page.next_cursor) return [...items.values()]
        cursor = page.next_cursor
      }
    })
    try {
      const [items, domains, links] = await Promise.all([
        inventory, domainsRequest.run(), invoke<Record<string, string[]>>('memory_domain_links_map'),
      ])
      if (!current()) return
      const memories = withMemoryDomains(items, domains, links)
      set((state) => ({ memories, memoryCacheReady: true,
        memoryLoadState: { ...state.memoryLoadState, inventory: 'ready' } }))
    } catch (error) {
      if (current()) setLoadState({ inventory: 'error', importance: 'error' })
      abandoned = true // A failed parallel lookup must stop the next SQLite page.
      throw error
    }
    await fullImportanceRequest.run(true)
  })

  return {
  hookStatus: null,

  qoderHookStatus: null,

  codexHookStatus: null,

  workbuddyHookStatus: null,

  dshHookStatus: null,
  geminiHookStatus: null,
  antigravityHookStatus: null,
  minimaxHookStatus: null,
  kimiHookStatus: null,
  copilotHookStatus: null,
  zcodeHookStatus: null,

  ingestStatus: null,

  memoryInjectionLogs: [],

  memoryInjectionStats: [],

  agentSources: [],

  l2Documents: [],

  l3Documents: [],

  inventoryRevision: 0,
  importanceRevision: 0,

  memoryCacheReady: false,

  memoryLoadState: { inventory: 'idle', domains: 'idle', importance: 'idle', l2: 'idle', l3: 'idle' },

  memories: [],
  memoryDomains: [],
  selectedMemoryDomainId: 'all',
  selectedMemoryType: 'all',

  lastSearchResults: [],

  lastSearchQuery: '',

  lastSearchRetrieval: null,

  lastSearchEvidenceAccess: null,

  importance: {},

  loading: false,

  async checkIngest({ hooks = true } = {}) {
    const revision = ++ingestRequest
    await Promise.all([
      invoke<IngestStatus>('memory_ingest_status').then((ingest) => {
        if (revision === ingestRequest) set((state) => jsonEqual(state.ingestStatus, ingest) ? state : { ingestStatus: ingest })
      }).catch(() => {}),
      hooks ? get().checkHookStatuses() : undefined,
    ])
  },

  async checkHookStatuses() {
    const revision = ++hookRequest
    try {
      const [hook, qoderHook, codexHook, workbuddyHook, dshHook, geminiHook, antigravityHook, minimaxHook, kimiHook, copilotHook, zcodeHook] = await Promise.all([
        invoke<HookStatus>('memory_hook_status', { agentType: 'claude' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'qoder' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'codex' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'workbuddy' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'dsh' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'gemini' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'antigravity' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'minimax' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'kimi' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'copilot' }),
        invoke<HookStatus>('memory_hook_status', { agentType: 'zcode' }),
      ])
      if (revision !== hookRequest) return
      set((state) => (
        jsonEqual(state.hookStatus, hook) && jsonEqual(state.qoderHookStatus, qoderHook) && jsonEqual(state.codexHookStatus, codexHook) && jsonEqual(state.workbuddyHookStatus, workbuddyHook) && jsonEqual(state.dshHookStatus, dshHook) && jsonEqual(state.geminiHookStatus, geminiHook) && jsonEqual(state.antigravityHookStatus, antigravityHook)
          && jsonEqual(state.minimaxHookStatus, minimaxHook) && jsonEqual(state.kimiHookStatus, kimiHook) && jsonEqual(state.copilotHookStatus, copilotHook) && jsonEqual(state.zcodeHookStatus, zcodeHook)
          ? state
          : { hookStatus: hook, qoderHookStatus: qoderHook, codexHookStatus: codexHook, workbuddyHookStatus: workbuddyHook, dshHookStatus: dshHook, geminiHookStatus: geminiHook, antigravityHookStatus: antigravityHook, minimaxHookStatus: minimaxHook, kimiHookStatus: kimiHook, copilotHookStatus: copilotHook, zcodeHookStatus: zcodeHook }
      ))
    } catch {
      /* 浏览器预览下无 Tauri 后端，忽略 */
    }
  },

  // Hook 安装/卸载只改 Agent 配置文件；按钮只等 Hook 状态（不读账本）。
  // 采集管道状态要读账本，账本被长事务占用时可能很慢，放到后台刷新，
  // 不让按钮一直转圈。
  async installHook(agentType = 'claude'): Promise<void> {
    await invoke<string[]>('memory_hook_install', { agentType })
    await get().checkHookStatuses()
    void get().checkIngest({ hooks: false })
  },

  async uninstallHook(agentType = 'claude') {
    await invoke('memory_hook_uninstall', { agentType })
    await get().checkHookStatuses()
    void get().checkIngest({ hooks: false })
  },

  async setIngestEnabled(on) {
    await invoke('memory_ingest_set_enabled', { enabled: on })
    // 开关本身已生效；先更新界面，完整状态在后台刷新。
    set((state) => (state.ingestStatus ? { ingestStatus: { ...state.ingestStatus, enabled: on } } : state))
    void get().checkIngest({ hooks: false })
  },

  async organizeConversations() {
    try {
      return await invoke<OrganizeConversationsResult>('memory_ingest_organize_conversations')
    } finally {
      // Partial results are kept when extraction is interrupted.
      await Promise.all([useTelemetryStore.getState().checkTelemetry(), get().invalidateMemoryViews(), get().checkIngest({ hooks: false })])
    }
  },

  async cancelOrganize() {
    const requested = await invoke<boolean>('memory_ingest_cancel_organize')
    await get().checkIngest({ hooks: false })
    return requested
  },

  async loadPendingSessions(limit?: number) {
    return invoke<PendingMemorySession[]>('memory_pending_l1_sessions', { limit: limit ?? 200 })
  },

  async loadConversationDetail(eventKey) {
    return invoke<MemoryConversationDetail>('memory_l1_conversation_detail', { eventKey })
  },

  async organizeSession(eventKey) {
    try {
      return await invoke<OrganizeConversationsResult>('memory_ingest_organize_session', { eventKey })
    } finally {
      await Promise.all([useTelemetryStore.getState().checkTelemetry(), get().invalidateMemoryViews(), get().checkIngest({ hooks: false })])
    }
  },

  async importMemoryFolder(folder) {
    const result = await invoke<MemoryImportResult>('memory_import_folder', { folder })
    await Promise.all([get().invalidateMemoryViews(), useTelemetryStore.getState().checkTelemetry(), get().checkIngest({ hooks: false })])
    return result
  },

  async loadMemoryInjectionLogs() {
    try {
      // Hook 注入与 MCP 调用各取各的窗口：每轮提问都会产生 Hook 记录，
      // 共用一个窗口时 MCP 调用会被挤出列表。
      const [hookLogs, mcpLogs] = await Promise.all([
        invoke<MemoryInjectionLog[]>('memory_mcp_access_logs', { limit: 30, kind: 'hook' }),
        invoke<MemoryInjectionLog[]>('memory_mcp_access_logs', { limit: 30, kind: 'mcp' }),
      ])
      const logs = [...hookLogs, ...mcpLogs].sort((left, right) => right.id - left.id)
      set((state) => (jsonEqual(state.memoryInjectionLogs, logs) ? state : { memoryInjectionLogs: logs }))
    } catch {
      /* 浏览器预览或旧版后端不可用时保留当前内容。 */
    }
  },

  async loadInjectionStats() {
    try {
      const stats = await invoke<MemoryInjectionStats[]>('memory_injection_stats', { days: 30 })
      set((state) => (jsonEqual(state.memoryInjectionStats, stats) ? state : { memoryInjectionStats: stats }))
    } catch {
      /* 浏览器预览或旧版后端不可用时保留当前内容。 */
    }
  },

  async loadAgentSources() {
    const revision = ++sourceRequest
    try {
      const agentSources = await invoke<AgentSourceInfo[]>('agent_sources_list')
      if (revision === sourceRequest) set((state) => jsonEqual(state.agentSources, agentSources) ? state : { agentSources })
    } catch {
      /* 浏览器预览下无 Tauri 后端，忽略 */
    }
  },

  async setAgentSourceOverride(id, transcriptRoots = null, configHome = null) {
    const info = await invoke<AgentSourceInfo>('agent_source_set_override', {
      id,
      transcriptRoots: transcriptRoots ?? null,
      configHome: configHome ?? null,
    })
    await get().loadAgentSources()
    return info
  },

  async setAgentSourceScanEnabled(id, enabled) {
    const info = await invoke<AgentSourceInfo>('agent_source_set_scan_enabled', { id, enabled })
    await get().loadAgentSources()
    return info
  },

  async loadMemoryLayers(force = false) {
    const results = await Promise.allSettled([l2Request.run(force), l3Request.run(force)])
    const failure = results.find((result) => result.status === 'rejected')
    if (failure?.status === 'rejected') throw failure.reason
  },

  async consolidateShortTermMemory() {
    const result = await invoke<MemoryLayerRunResult>('memory_short_term_consolidate', { days: 30 })
    // Layer regeneration does not own user-defined L1 rows. Refresh both views
    // so older custom memories remain visible even after a large L1 rebuild.
    await Promise.all([get().loadMemoryLayers(true), get().invalidateMemoryViews()])
    return result
  },

  async draftLongTermProfile() {
    const result = await invoke<MemoryLayerRunResult>('memory_long_term_profile_draft')
    await Promise.all([get().loadMemoryLayers(true), get().invalidateMemoryViews()])
    return result
  },

  async publishLongTermProfile(documentId, content) {
    const document = await invoke<MemoryLayerDocument>('memory_long_term_profile_publish', { documentId, content: content ?? null })
    await get().loadMemoryLayers(true)
    return document
  },

  async updatePublishedMemoryDocument(documentId, content) {
    const document = await invoke<MemoryLayerDocument>('memory_layer_document_update', { documentId, content })
    await get().loadMemoryLayers(true)
    return document
  },

  async deleteLongTermProfileDraft(documentId) {
    await invoke('memory_long_term_profile_delete_draft', { documentId })
    await get().loadMemoryLayers(true)
  },

  async addUserMemory(content, memoryType, scope) {
    mutationLoads += 1
    syncLoading()
    try {
      const item = await invoke<MemoryItem>('local_memory_add_user', { content, memoryType, scope })
      await get().invalidateMemoryViews()
      return item
    } finally {
      mutationLoads -= 1
      syncLoading()
    }
  },

  async search(query, topK) {
    return runSearch(query, topK)
  },

  applyRecallResponse(response) {
    invalidateSearch()
    const domains = response.routing?.active_domains ?? []
    // This updates the inventory filter only after the explicit replay call.
    // The inspector sends the historical arguments unchanged, including auto
    // routing or multiple explicit domains; no replacement search runs here.
    const selectedDomain = domains.length === 1 && get().memoryDomains.some((domain) => domain.id === domains[0])
      ? domains[0] : 'all'
    const limit = response.retrieval?.result_limit
    if (typeof limit === 'number' && Number.isFinite(limit)) lastSearchLimit = Math.max(1, Math.min(50, Math.trunc(limit)))
    set({
      selectedMemoryDomainId: selectedDomain,
      lastSearchQuery: response.query ?? '',
      lastSearchResults: retrievalMemories(response, get().memoryDomains),
      lastSearchRetrieval: { ...response.retrieval, routing: response.routing },
      lastSearchEvidenceAccess: response.evidence_access ?? null,
    })
  },

  retainFullInventory(revalidate = false) {
    fullReaders += 1
    void get().listMemories(revalidate).catch(() => {})
    return () => {
      fullReaders -= 1
      if (!fullReaders) {
        inventoryRequest.invalidate()
        fullImportanceRequest.invalidate()
      }
    }
  },

  async listMemories(force = false) {
    if (!fullReaders || (!force && get().memoryCacheReady && get().memoryLoadState.importance === 'ready')) return
    await inventoryRequest.run(force)
  },

  async invalidateMemoryViews() {
    invalidateSearch()
    const revision = searchRevision
    set((state) => ({ inventoryRevision: state.inventoryRevision + 1, memoryCacheReady: false }))
    if (fullReaders) {
      domainsRequest.invalidate()
      await get().listMemories(true)
    }
    else {
      inventoryRequest.invalidate()
      await domainsRequest.run(true)
    }
    if (revision === searchRevision && get().lastSearchQuery.trim()) {
      await runSearch(get().lastSearchQuery, lastSearchLimit).catch(() => [])
    }
  },

  async loadMemoryDomains(force = false) {
    return domainsRequest.run(force)
  },

  async setSelectedMemoryDomain(domainId) {
    invalidateSearch()
    set({ selectedMemoryDomainId: domainId, lastSearchResults: [], lastSearchRetrieval: null })
    // Domain membership is applied by Rust; changing a filter does not mutate
    // the inventory or require another complete traversal of the library.
    await runSearch(get().lastSearchQuery, lastSearchLimit).catch(() => [])
  },

  async setSelectedMemoryType(memoryType) {
    invalidateSearch()
    set({ selectedMemoryType: memoryType, lastSearchResults: [], lastSearchRetrieval: null })
    await runSearch(get().lastSearchQuery, lastSearchLimit).catch(() => [])
  },

  async resetL1ForReextraction() {
    const result = await invoke<L1ResetResult>('local_memory_reset_for_reextraction')
    invalidateSearch()
    // The native reset preserves user-authored L1 entries. Do not publish an
    // empty library as a complete snapshot, or revive a pre-reset search.
    set({ lastSearchQuery: '', lastSearchResults: [], lastSearchRetrieval: null,
      memories: [], importance: {}, memoryCacheReady: false, l2Documents: [], l3Documents: [] })
    await Promise.all([get().invalidateMemoryViews(), get().loadMemoryLayers(true), useTelemetryStore.getState().checkTelemetry()])
    return result
  },

  async updateMemory(id, content) {
    await invoke('local_memory_update', { id, content })
    await get().invalidateMemoryViews()
  },

  async deleteMemory(id) {
    await invoke('local_memory_delete', { id })
    await get().invalidateMemoryViews()
  },

  async deleteMemoriesBatch(ids) {
    const result = await invoke<BatchDeleteResult>('local_memory_delete_batch', { ids })
    await get().invalidateMemoryViews()
    return result
  },

  async previewFilterDelete(domainId, memoryType) {
    return invoke<FilterDeletePreview>('local_memory_filter_delete_preview', {
      domainId: domainId === 'all' ? null : domainId,
      memoryType: memoryType === 'all' ? null : memoryType,
    })
  },

  async deleteMemoriesByFilter(domainId, memoryType, includeUserDefined) {
    const result = await invoke<BatchDeleteResult>('local_memory_delete_by_filter', {
      domainId: domainId === 'all' ? null : domainId,
      memoryType: memoryType === 'all' ? null : memoryType,
      includeUserDefined,
    })
    await get().invalidateMemoryViews()
    return result
  },

  refreshImportance: () => queueRanking(recalculateImportance),

  setMemoryPinned: (memoryId, pinned) => queueRanking(async () => {
    await invoke('memory_importance_set_pinned', { memoryId, pinned })
    return recalculateImportance()
  }),
  }
})

/** Subscribe only to fields owned by this feature. */
export function useMemoryFields<const K extends keyof MemoryStore>(...keys: K[]): Pick<MemoryStore, K> {
  return useMemoryStore(useShallow((state) => {
    const selected = {} as Pick<MemoryStore, K>
    for (const key of keys) selected[key] = state[key]
    return selected
  }))
}
