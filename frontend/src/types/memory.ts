import type { EvidenceAccess } from './memoryEvidence'

/** get / search 返回的记忆条目 */
export interface MemoryDomainItem {
  id: string
  name: string
  description: string
  memory_count: number
}

export interface MemoryItem {
  id: string
  memory: string
  memory_type?: string
  durability?: 'session' | 'short_term' | 'long_term'
  /** 用户手动添加的自定义记忆：只有用户能删改，自动整理会跳过。 */
  user_defined?: boolean
  pinned?: boolean
  priority_tier?: string
  last_update_at?: string
  event_time?: string | null
  score?: number | null
  retrieval_source?: 'memory' | 'conversation' | 'local'
  retrieval_method?: 'semantic' | 'keyword' | 'local' | 'hybrid'
  semantic_score?: number | null
  keyword_score?: number | null
  fused_score?: number
  semantic_rank?: number | null
  keyword_rank?: number | null
  rank?: number
  source?: string
  /** L1 主题标签，用于记忆总览筛选。 */
  domains?: MemoryDomainItem[]
  session_id?: string
  source_agent?: string
  occurred_at?: string
}

/** Shared Rust retrieval response; optional metadata supports older backends. */
export interface MemoryRetrievalDiagnostics {
  request_id?: string
  trace_status?: 'saved' | 'unavailable'
  trace_truncated?: boolean
  result_limit?: number
  budget_ms?: number
  injected_chars?: number
  mode?: string
  fusion?: string
  semantic_candidates?: number
  local_keyword_candidates?: number
  keyword_expansion?: { status: string, variants: number, searched: number, added_candidates: number, elapsed_ms: number }
  selected_count?: number
  unique_candidates?: number
  discarded_candidates?: number
  ranking_version?: string
  index?: { total: number | null, cached: number | null, pending: number | null }
  timings_ms?: { routing: number, keyword: number, semantic: number, keyword_expansion?: number, selection: number, total: number }
  [key: string]: unknown
}

export interface MemoryRetrievalRouting {
  active_domains?: string[]
  mode?: string
  [key: string]: unknown
}

export interface MemoryRetrievalHit {
  id: string
  content: string
  type?: string
  durability?: MemoryItem['durability']
  user_defined?: boolean
  pinned?: boolean
  priority_tier?: string
  updated_at?: string
  event_time?: string | null
  source_agent?: string | null
  session_id?: string | null
  domains?: string[]
  score?: number | null
  semantic_score?: number | null
  keyword_score?: number | null
  fused_score?: number
  semantic_rank?: number | null
  keyword_rank?: number | null
  rank?: number
  source?: string
}

export interface MemoryRetrievalResponse {
  query?: string
  routing?: MemoryRetrievalRouting
  retrieval?: MemoryRetrievalDiagnostics
  evidence_access?: EvidenceAccess
  memories: MemoryRetrievalHit[]
}

export interface MemoryImportance {
  memory_id: string
  score: number
  supporting_sessions: number
  supporting_agents: number
  duplicate_count: number
  recall_count: number
  pinned: boolean
  updated_at: string
}

export interface LocalMemoryStats {
  total: number
  facts: number
  preferences: number
  session_only: number
  short_term: number
  long_term: number
}

export interface BatchDeleteResult {
  deleted: number
  skipped_plaza: number
  not_found: number
}

export interface FilterDeletePreview {
  total_matched: number
  auto_count: number
  user_defined_count: number
  plaza_excluded_count: number
}

export interface L1ResetResult {
  cleared_l1: number
  cleared_derived_documents: number
  requeued_conversations: number
}

export interface MemoryImportanceSummary {
  reviewed: number
  high: number
  medium: number
  low: number
  message: string
}

export interface MemoryLayerDocument {
  id: string
  layer: 'l2' | 'l3'
  scope: string
  content: string
  state: 'draft' | 'published' | 'archived' | 'failed'
  token_estimate: number
  source_count: number
  window_start?: string | null
  window_end?: string | null
  created_at: string
  published_at?: string | null
}

export interface MemoryLayerRunResult {
  document: MemoryLayerDocument
  selected_l1_count: number
  stage_count: number
  message: string
}

export type RefinementRunStatus = 'analyzing' | 'cancelling' | 'ready' | 'cancelled' | 'failed' | 'applied' | 'reverted'
export type RefinementActionKind = 'rewrite' | 'merge' | 'metadata' | 'archive' | 'conflict'
export type RefinementActionStatus = 'pending' | 'applied' | 'skipped' | 'kept' | 'stale' | 'reverted' | 'deleted'

export interface RefinementMemory {
  id: string
  memory: string
  memory_type: string
  durability: string
  source: string
  session_id: string
  event_time: string | null
  updated_at: string
  domains: string[]
  source_excerpt: string | null
}

export interface RefinementAction {
  id: string
  kind: RefinementActionKind
  originals: RefinementMemory[]
  content: string
  memory_type: string
  durability: string
  reason: string
  evidence: string[]
  status: RefinementActionStatus
  message: string | null
  /** Generated basis for the proposed conflict content; absent on older saved runs. */
  recommended_source_id?: string | null
}

export interface ReviewRetry {
  attempt: number
  at: string
}

export interface RefinementRun {
  retry?: ReviewRetry | null
  id: string
  created_at: string
  updated_at: string
  status: RefinementRunStatus
  domain_id: string | null
  incremental: boolean
  total: number
  processed: number
  protected: number
  remaining: number
  actions: RefinementAction[]
  warnings: string[]
  activity?: string | null
  cursor_batch?: number
  total_batches?: number
  completed_batches?: number
  retry_batches?: number
  last_batch_summary?: string | null
}

export interface RefinementHistorySnapshot {
  count: number
  revision: string
}

export interface RefinementSelection {
  action_id: string
  content?: string
  /** Omitted inherits source labels; an empty list explicitly selects unclassified. */
  domain_ids?: string[]
  /** Explicit source for a human conflict decision; content must also be provided. */
  conflict_source_id?: string
}

export interface RefinementDeleteSelection {
  action_id: string
  expected_status: RefinementActionStatus
}

export type DreamingMode = 'review_only' | 'safe_auto' | 'full_auto'
export type DreamRunStatus = 'running' | 'completed' | 'paused_budget' | 'paused_daily' | 'yielded_busy' | 'paused_user' | 'paused_provider' | 'retry_wait' | 'abandoned' | 'failed' | 'reverted' | 'partially_reverted' | 'undo_blocked'

export interface DreamDailyBudget {
  calls: number
  tokens: number
  cost_micros: number
  input_micros: number
  output_micros: number
}

export interface DreamDailyUsage {
  day: string
  reset_at: string
  calls: number
  tokens: number
  cost_micros: number
  unpriced_calls: number
  estimated_calls: number
}

export interface DreamingConfig {
  daily_budget: DreamDailyBudget
  enabled: boolean
  mode: DreamingMode
  interval_hours: number
  min_new_memories: number
  idle_minutes: number
  quiet_hours_enabled: boolean
  quiet_start_hour: number
  quiet_end_hour: number
}

export interface DreamScanProgress {
  scanned_count: number
  compared: number
  updated_at_ms: number
}

export interface DreamRunSummary {
  scan_progress_at_ms?: number | null
  scanning_with_review?: boolean
  review_interleaved?: boolean
  review_wait?: 'retry_wait' | 'paused_provider' | 'paused_daily' | 'failed' | null
  single_retry_cluster?: number | null
  daily_pause?: {
    day: string
    reason: 'calls' | 'tokens' | 'cost' | 'price'
    required_tokens: number
    required_micros: number | null
  } | null
  auto_merged: number
  auto_metadata: number
  auto_archived: number
  auto_rewritten: number
  auto_decisions?: boolean
  auto_resolved?: number
  auto_kept?: number
  auto_deleted_l1?: number
  auto_purged_l0?: number
  reversible_count: number
  undo_restored_count: number
  exact_duplicates_found: number
  semantic_clusters_found: number
  session_clusters_found: number
  cold_candidates_found: number
  hot_memories_count: number
  total_clusters: number
  local_reviewed_clusters: number
  local_tracking: boolean
  local_reviewed_targets: number
  queue_pages: number
  queue_planned: boolean
  missing_vectors: number
  retry_at?: string | null
  transient_streak?: number
  pause_reason?: string | null
  error?: string | null
  notes: string[]
}

export interface DreamFailure {
  cluster_id: number
  domain: string
  targets: number
  failures: number
  reason: string
  failed_at: string | null
}

export interface DreamFailurePage {
  rows: DreamFailure[]
  total: number
  active_cluster_id: number | null
  legacy: boolean
}

export interface DreamRetry {
  dream_id: string
  cluster_id: number
  failures: number
}

export interface DreamReviewView extends RefinementRun {
  decision: { changed: string[]; already_processed: string[]; stale: string[] }
  manual_action_ids: string[]
  rejected_action_ids: string[]
  replacement_action_ids: string[]
}

export interface DreamRunRecord {
  id: string
  refinement_run_id: string | null
  started_at: string
  finished_at: string | null
  mode: DreamingMode | string
  status: DreamRunStatus | string
  scanned_count: number
  skipped_clean_count: number
  clusters_reviewed: number
  llm_calls: number
  auto_applied_count: number
  pending_review_count: number
  conflicts_count: number
  l3_draft_updated: boolean
  summary: DreamRunSummary
}

export interface DreamRecallSample {
  requests: number
  nonempty: number
  results: number
}

export interface DreamHealth {
  live_l1: number
  pending_l1: number | null
  pending_actions: number
  active_replacements: number
  run: {
    id: string
    scanned: number
    skipped_clean: number
    clusters: number
    local_clusters: number | null
    local_only: number | null
    calls: number
    tokens: number | null
    cost_micros: number | null
    estimated_calls: number
    purged: number
    purged_bytes: number | null
    reduced_l1: number
    accepted: number
    decisions: number
    automatic: number
    reverted: number
    recall: { seconds: number; before: DreamRecallSample; after: DreamRecallSample } | null
  } | null
}

export interface DreamingStatusView {
  daily_usage: DreamDailyUsage
  daily_blocked: boolean
  rejection_count: number
  config: DreamingConfig
  running: boolean
  active_dream_id: string | null
  queued_dream_id: string | null
  pending_unreviewed: number | null
  last_run_at: string | null
  last_error: string | null
  last_yielded_at: string | null
  latest_run: DreamRunRecord | null
}

/** 自动沉淀管道（hook 回调）相关类型 */
export interface IngestLog {
  at: string
  agent_id: string
  kind: 'memory' | 'skill'
  state: 'working' | 'stored' | 'retrying' | 'failed' | 'cancelled'
  detail: string
}

/** 可安装记忆 Hook（或等价注入插件）的 Agent；dsh 走 cordis 注入插件。 */
export type HookAgentType = 'claude' | 'qoder' | 'codex' | 'workbuddy' | 'minimax' | 'kimi' | 'copilot' | 'zcode' | 'dsh' | 'gemini' | 'antigravity'

export interface HookStatus {
  installed: boolean
  agent_type: string
  events: string[]
}

export interface ExtractionProgress {
  total: number
  attempted: number
  succeeded: number
  failed: number
  batch_index: number
  batch_total: number
}

export interface IngestStatus {
  enabled: boolean
  buffered_sessions: number
  model_provider_id: string | null
  model_ready: boolean
  manual_extraction_running: boolean
  manual_extraction_cancelling: boolean
  extraction_progress: ExtractionProgress
  recent: IngestLog[]
}

/** Result of importing a user-selected folder of exported Agent memories. */
export interface MemoryImportResult {
  folder: string
  scanned_files: number
  recognized_files: number
  skipped_files: number
  imported_memories: number
  message: string
}

export interface OrganizeConversationsResult {
  attempted: number
  succeeded: number
  failed: number
  failure_reasons: string[]
  cancelled: boolean
}

/** 「待提取记忆」面板的一行：已完成但尚未成功提炼为记忆的会话。 */
export interface PendingMemorySession {
  event_key: string
  source: string
  session_id: string
  occurred_at: string
  message_count: number
  l1_state: string
  error: string | null
  excerpt: string
}

/** 面板弹窗展示的完整 sanitized 对话（仅 user/assistant 正文）。 */
export interface MemoryConversationDetail {
  event_key: string
  source: string
  session_id: string
  occurred_at: string
  message_count: number
  l1_state: string
  error: string | null
  conversation_text: string
}

// Compatibility exports for consumers outside the feature modules.
export type * from './agentSources'
export type * from './mcp'
export type * from './memoryInjection'
export type * from './telemetry'
export type * from './skill'
