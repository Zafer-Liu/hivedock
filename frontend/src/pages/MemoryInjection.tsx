import { memo, useCallback, useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { useTranslation } from 'react-i18next'
import { ArrowLeft, Check, CheckCircle2, ChevronDown, ChevronRight, ChevronUp, Cloud, Copy, Gauge, Loader2, PenLine, RefreshCw, RotateCcw, Server, Settings2, Zap } from 'lucide-react'
import { useMcpFields } from '../store/mcpStore'
import { useMemoryFields } from '../store/memoryStore'
import { deriveCloudMcpState, useCloudVaultFields, useCloudVaultStore } from '../store/cloudVaultStore'
import { cloudKindLabelKey, cloudMcpStateStyle, copyText, mobileEndpoints } from '../lib/cloudVaultUi'
import { useVisiblePolling } from '../hooks/useVisiblePolling'
import { ErrorRecovery, type RecoveryTarget } from '../components/ErrorRecovery'
import type { HookAgentType, HookStatus } from '../types/memory'
import type { MemoryMcpTarget } from '../types/mcp'
import { displayFullTime } from '../components/ConversationDialog'
import { MemoryBreadcrumb } from '../components/MemoryBreadcrumb'
import { isInjectionReady } from '../lib/memoryAgentStatus'
import { activityClient, memoryActivity } from '../lib/memoryActivity'
import { memoryMessage } from '../lib/memoryMessages'

const HOOK_AGENTS: { id: HookAgentType; label: string }[] = [
  { id: 'codex', label: 'Codex' }, { id: 'claude', label: 'Claude Code' },
  { id: 'qoder', label: 'Qoder' }, { id: 'workbuddy', label: 'WorkBuddy' },
  { id: 'minimax', label: 'MiniMax Code' }, { id: 'kimi', label: 'Kimi' },
  { id: 'copilot', label: 'GitHub Copilot' }, { id: 'zcode', label: 'ZCode' },
  { id: 'dsh', label: 'DeepSeek Harness' },
  { id: 'gemini', label: 'Gemini CLI' }, { id: 'antigravity', label: 'Antigravity' },
]

const activityRow = 'flex w-full flex-wrap items-center gap-x-2 gap-y-1 px-2.5 py-2 text-left text-xs'

type McpWritePolicy = 'direct' | 'review' | 'disabled'

interface McpWriteQueueItem {
  id: string
  action: 'save' | 'forget'
  status: string
  client_name: string
  target_memory_id: string | null
  scope: string
  memory_type: string
  content: string
  domains: string[]
  pinned: boolean
  event_time: string | null
  reason: string | null
  created_at: string
  resolved_at: string | null
}

function parseWriteLogMeta(detail: string | null | undefined): {
  status?: string
  id?: string
  content?: string
  deleted_content?: string
  memory_type?: string
  scope?: string
  event_time?: string | null
  domains?: string[]
  pinned?: boolean
} | null {
  if (!detail) return null
  try {
    const parsed = JSON.parse(detail) as { result?: Record<string, unknown> }
    const result = parsed?.result
    if (!result || typeof result !== 'object') return null
    return {
      status: typeof result.status === 'string' ? result.status : undefined,
      id: typeof result.id === 'string' ? result.id : undefined,
      content: typeof result.content === 'string' ? result.content : undefined,
      deleted_content: typeof result.deleted_content === 'string' ? result.deleted_content : undefined,
      memory_type: typeof result.memory_type === 'string' ? result.memory_type : undefined,
      scope: typeof result.scope === 'string' ? result.scope : undefined,
      event_time: typeof result.event_time === 'string' ? result.event_time : null,
      domains: Array.isArray(result.domains) ? result.domains.filter((d): d is string => typeof d === 'string') : undefined,
      pinned: typeof result.pinned === 'boolean' ? result.pinned : undefined,
    }
  } catch {
    return null
  }
}

export const MemoryInjection = memo(function MemoryInjection({ onBack, onOpenCapture, onOpenCloudSettings, active = true }: { onBack: () => void; onOpenCapture: () => void; onOpenCloudSettings?: () => void; active?: boolean }) {
  const { t } = useTranslation()
  const { hookStatus, qoderHookStatus, codexHookStatus, workbuddyHookStatus, dshHookStatus, geminiHookStatus, antigravityHookStatus, minimaxHookStatus, kimiHookStatus, copilotHookStatus, zcodeHookStatus, agentSources, memoryInjectionLogs, memoryInjectionStats, checkIngest, installHook, loadAgentSources, loadMemoryInjectionLogs, loadInjectionStats, setAgentSourceScanEnabled } = useMemoryFields('hookStatus', 'qoderHookStatus', 'codexHookStatus', 'workbuddyHookStatus', 'dshHookStatus', 'geminiHookStatus', 'antigravityHookStatus', 'minimaxHookStatus', 'kimiHookStatus', 'copilotHookStatus', 'zcodeHookStatus', 'agentSources', 'memoryInjectionLogs', 'memoryInjectionStats', 'checkIngest', 'installHook', 'loadAgentSources', 'loadMemoryInjectionLogs', 'loadInjectionStats', 'setAgentSourceScanEnabled')
  const { memoryMcp, checkMemoryMcp, installMemoryMcp, uninstallMemoryMcp, dshBridge, loadDshBridge, setDshBridge } = useMcpFields('memoryMcp', 'checkMemoryMcp', 'installMemoryMcp', 'uninstallMemoryMcp', 'dshBridge', 'loadDshBridge', 'setDshBridge')
  const { status: cloudStatus, probe: cloudProbe, probing: cloudProbing, refreshStatus: refreshCloudStatus, runProbe: runCloudProbe } = useCloudVaultFields('status', 'probe', 'probing', 'refreshStatus', 'runProbe')
  const [copiedCloudKey, setCopiedCloudKey] = useState<string | null>(null)
  const [hookAction, setHookAction] = useState<string | null>(null)
  const [mcpAction, setMcpAction] = useState<string | null>(null)
  const [scanAction, setScanAction] = useState<string | null>(null)
  const [refreshing, setRefreshing] = useState(false)
  const [expandedLogId, setExpandedLogId] = useState<number | null>(null)
  const [logsExpanded, setLogsExpanded] = useState(false)
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err'; text: string; recovery?: RecoveryTarget } | null>(null)
  const [writePolicy, setWritePolicy] = useState<McpWritePolicy>('direct')
  const [writePolicyBusy, setWritePolicyBusy] = useState(false)
  const [writeQueue, setWriteQueue] = useState<McpWriteQueueItem[]>([])
  const [queueBusyId, setQueueBusyId] = useState<string | null>(null)
  const [undoBusyLogId, setUndoBusyLogId] = useState<number | null>(null)
  const [handledLogIds, setHandledLogIds] = useState<Set<number>>(() => new Set())
  const SUMMARY_PREVIEW_COUNT = 5

  const loadWriteControls = useCallback(async () => {
    try {
      const [policy, queue] = await Promise.all([
        invoke<McpWritePolicy>('mcp_memory_write_policy_get'),
        invoke<McpWriteQueueItem[]>('mcp_memory_write_queue_list', { status: 'pending' }),
      ])
      setWritePolicy(policy)
      setWriteQueue(queue)
    } catch {
      // Keep current state when backend is unavailable during initial shell paint.
    }
  }, [])

  useEffect(() => {
    if (!active) return
    void loadAgentSources()
    void checkMemoryMcp().catch(() => {})
    void loadDshBridge().catch(() => {})
    void loadWriteControls()
    void refreshCloudStatus().then((next) => {
      if (next?.configured && next.enabled && !useCloudVaultStore.getState().probe) {
        void runCloudProbe()
      }
    })
  }, [active, loadAgentSources, checkMemoryMcp, loadDshBridge, loadWriteControls, refreshCloudStatus, runCloudProbe])
  useVisiblePolling(checkIngest, 30_000, active)
  useVisiblePolling(loadMemoryInjectionLogs, 10_000, active)
  useVisiblePolling(loadWriteControls, 10_000, active)
  useVisiblePolling(loadInjectionStats, 30_000, active)

  function flash(kind: 'ok' | 'err', text: string, recovery?: RecoveryTarget) {
    const next = { kind, text, recovery }
    setNotice(next)
    if (kind === 'ok') setTimeout(() => setNotice(current => current === next ? null : current), 3500)
  }
  async function handleRefresh() {
    if (refreshing) return
    setRefreshing(true)
    try {
      const cloudTask = refreshCloudStatus().then((next) => {
        if (next?.configured && next.enabled) return runCloudProbe({ force: true })
        return null
      })
      await Promise.all([checkIngest(), loadAgentSources(), loadMemoryInjectionLogs(), loadInjectionStats(), loadWriteControls(), cloudTask])
    }
    catch (error) { flash('err', String(error)) }
    finally { setRefreshing(false) }
  }
  async function handlePolicyChange(next: McpWritePolicy) {
    if (writePolicyBusy || next === writePolicy) return
    setWritePolicyBusy(true)
    try {
      const saved = await invoke<McpWritePolicy>('mcp_memory_write_policy_set', { policy: next })
      setWritePolicy(saved)
      flash('ok', t('memory.injection.writeControl.policySaved'))
    } catch (error) {
      flash('err', String(error))
    } finally {
      setWritePolicyBusy(false)
    }
  }
  async function handleQueueResolve(id: string, approve: boolean) {
    if (queueBusyId) return
    setQueueBusyId(id)
    try {
      await invoke('mcp_memory_write_queue_resolve', { id, approve })
      await Promise.all([loadWriteControls(), loadMemoryInjectionLogs()])
      flash('ok', t(approve ? 'memory.injection.writeControl.approvedToast' : 'memory.injection.writeControl.rejectedToast'))
    } catch (error) {
      flash('err', String(error))
    } finally {
      setQueueBusyId(null)
    }
  }
  async function handleUndoWrite(logId: number, memoryId: string) {
    if (undoBusyLogId !== null) return
    setUndoBusyLogId(logId)
    try {
      await invoke('mcp_memory_undo_write', { memoryId })
      setHandledLogIds((prev) => new Set(prev).add(logId))
      flash('ok', t('memory.injection.writeControl.undoToast'))
    } catch (error) {
      flash('err', String(error))
    } finally {
      setUndoBusyLogId(null)
    }
  }
  async function handleRestoreForgotten(logId: number, meta: NonNullable<ReturnType<typeof parseWriteLogMeta>>) {
    if (undoBusyLogId !== null || !meta.deleted_content) return
    setUndoBusyLogId(logId)
    try {
      await invoke('mcp_memory_restore_forgotten', {
        content: meta.deleted_content,
        memoryType: meta.memory_type ?? 'fact',
        scope: meta.scope ?? 'l1',
        eventTime: meta.event_time ?? null,
        domains: meta.domains ?? null,
        pinned: meta.pinned ?? false,
      })
      setHandledLogIds((prev) => new Set(prev).add(logId))
      flash('ok', t('memory.injection.writeControl.restoreToast'))
    } catch (error) {
      flash('err', String(error))
    } finally {
      setUndoBusyLogId(null)
    }
  }
  async function handleCloudCopy(key: string, value: string) {
    const ok = await copyText(value)
    if (!ok) {
      flash('err', t('memory.injection.cloudMcp.copyFailed'))
      return
    }
    setCopiedCloudKey(key)
    window.setTimeout(() => setCopiedCloudKey((curr) => (curr === key ? null : curr)), 2000)
  }
  const cloudMcpState = deriveCloudMcpState(cloudStatus, cloudProbe, cloudProbing)
  const cloudMcpStyle = cloudMcpStateStyle(cloudMcpState)
  const cloudMcp = cloudProbe?.mcp
  const cloudKind = cloudStatus?.kind ?? cloudProbe?.kind ?? 'server'
  const cloudHost = cloudProbe?.host ?? cloudStatus?.host
  const cloudEndpoints = cloudKind === 'server' && cloudStatus?.configured
    ? mobileEndpoints(cloudProbe?.base_url ?? cloudStatus.base_url)
    : null
  const cloudPrompt = t('memory.injection.cloudMcp.systemPromptText')
  const hookStatusByAgent: Record<string, HookStatus | null> = {
    codex: codexHookStatus, claude: hookStatus, qoder: qoderHookStatus, workbuddy: workbuddyHookStatus,
    dsh: dshHookStatus,
    gemini: geminiHookStatus, antigravity: antigravityHookStatus,
    minimax: minimaxHookStatus, kimi: kimiHookStatus, copilot: copilotHookStatus, zcode: zcodeHookStatus,
  }
  // agentSources 的 id 与共享记忆 MCP 的目标 id 并不一致，按来源映射。
  // Claude 的 CLI 与 Desktop 是两份独立配置，分别显示；Codex 两端共用 config.toml，只显示一个真实状态。
  const mcpTargetsBySource: Record<string, string[]> = {
    codex: ['codex_cli'], claude: ['claude_cli', 'claude_desktop'], qoder: ['qoder'], workbuddy: ['workbuddy'],
    minimax: ['minimax'], kimi: ['kimi'], zcode: ['zcode'], dsh: ['dsh'],
    gemini: ['gemini'], antigravity: ['antigravity'],
  }
  const mcpTargetLabel: Record<string, string> = {
    claude_cli: 'Claude Code', claude_desktop: 'Claude Desktop', codex_cli: 'Codex',
    qoder: 'Qoder', workbuddy: 'WorkBuddy', minimax: 'MiniMax Code', kimi: 'Kimi', zcode: 'ZCode', dsh: 'DeepSeek Harness',
    gemini: 'Gemini CLI', antigravity: 'Antigravity',
  }
  const hookLogs = memoryInjectionLogs.filter(log => log.tool_name === 'session_start_inject' || log.tool_name === 'prompt_inject')
  const mcpLogs = memoryInjectionLogs.filter(log => log.tool_name !== 'session_start_inject' && log.tool_name !== 'prompt_inject')
  const statusLoaded = Object.values(hookStatusByAgent).some(Boolean)
  const injectEnabled = (hook: HookStatus | null) => isInjectionReady(hook)
  const readyCount = HOOK_AGENTS.filter(agent => injectEnabled(hookStatusByAgent[agent.id])).length
  const scanReadyCount = agentSources.filter(source => source.scan_enabled && source.transcript_roots.some(root => root.exists)).length
  async function handleHookInstall(agentType: HookAgentType, label: string) {
    if (hookAction) return
    setHookAction(agentType)
    try { await installHook(agentType); flash('ok', t('memory.injection.injectEnabledToast', { label })) }
    catch (error) { flash('err', t('memory.injection.hookInstallFailed', { error: String(error) })) }
    finally { setHookAction(null) }
  }
  // dsh 的注入由独立桥接插件（dsh-vibe-assistant-bridge）接管：一键接入 =
  // 经 dsh 官方插件通道安装并自动迁移旧内嵌插件与记忆 MCP 注册。
  async function handleBridgeInstall() {
    if (hookAction) return
    setHookAction('dsh')
    try {
      await setDshBridge(true)
      flash('ok', t('memory.injection.bridgeEnabledToast', { label: 'DeepSeek Harness' }))
    } catch (error) { flash('err', t('memory.injection.bridgeInstallFailed', { error: String(error) })) }
    finally {
      setHookAction(null)
      void loadDshBridge().catch(() => {})
    }
  }
  async function handleScanToggle(id: string, enabled: boolean) {
    if (scanAction) return
    setScanAction(id)
    try { await setAgentSourceScanEnabled(id, enabled) }
    catch (error) { flash('err', t('memory.capture.scanToggleFailed', { error: String(error) })) }
    finally { setScanAction(null) }
  }
  async function handleMcpToggle(target: string, label: string, install: boolean) {
    if (mcpAction) return
    setMcpAction(target)
    try {
      if (install) await installMemoryMcp(target as MemoryMcpTarget)
      else await uninstallMemoryMcp(target as MemoryMcpTarget)
      await checkMemoryMcp().catch(() => {})
      flash('ok', t(install ? 'mcpLibrary.memoryMcpInstalledToast' : 'mcpLibrary.memoryMcpRemovedToast', { label }))
    } catch (error) {
      flash('err', t('mcpLibrary.memoryMcpActionFailed', { error: String(error) }))
    } finally {
      setMcpAction(null)
    }
  }

  return <div className="h-full overflow-y-auto bg-[var(--app-canvas)] text-slate-900 dark:text-slate-100">
    <div className="app-page-fluid py-6 lg:py-8">
      <header className="fluent-page-header flex flex-wrap items-start justify-between gap-4 border-b border-slate-200 pb-5 dark:border-slate-800">
        <div className="flex items-start gap-3">
          <button type="button" onClick={onBack} className="mt-0.5 inline-flex h-9 w-9 items-center justify-center rounded-lg text-slate-500 transition hover:bg-slate-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-violet-500 dark:hover:bg-slate-800" aria-label={t('memory.injection.back')}><ArrowLeft size={19} /></button>
          <div><MemoryBreadcrumb currentKey="memory.injection.title" onBack={onBack} /><h1 className="mt-1 font-semibold tracking-tight">{t('memory.injection.title')}</h1><p className="mt-1 max-w-2xl text-sm leading-6 text-slate-500 dark:text-slate-400">{t('memory.injection.desc')}</p></div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {notice && <span className={`rounded-lg px-3 py-2 text-xs ${notice.kind === 'ok' ? 'bg-emerald-500/10 text-emerald-700 dark:text-emerald-300' : 'bg-red-500/10 text-red-700 dark:text-red-300'}`} role="status">{notice.kind === 'err' ? memoryMessage(notice.text, t) : notice.text}</span>}
          <button type="button" onClick={() => { void handleRefresh() }} disabled={refreshing} className="inline-flex h-9 items-center gap-2 rounded-lg border border-slate-200 bg-white px-3 text-sm font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-violet-500 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"><RefreshCw size={15} className={refreshing ? 'animate-spin motion-reduce:animate-none' : ''} />{t('memory.injection.refreshStatus')}</button>
        </div>
      </header>
      {notice?.kind === 'err' && <ErrorRecovery error={notice.text} fallback={notice.recovery} onRetry={() => { void handleRefresh() }} disabled={refreshing} />}
      <div className="mt-6 flex flex-wrap items-center gap-x-6 gap-y-2 border-b border-slate-200 pb-5 text-sm dark:border-slate-800" aria-label={t('memory.injection.overviewLabel')}>
        <span className="text-slate-500 dark:text-slate-400">{t('memory.injection.injectCard')}</span>
        <strong className="font-mono text-lg tabular-nums">{statusLoaded ? `${readyCount} / ${HOOK_AGENTS.length}` : '—'}</strong>
        <span className="text-xs text-slate-500 dark:text-slate-400">{t('memory.injection.injectCardHint', { count: HOOK_AGENTS.length })}</span>
        <span className="text-xs text-slate-500 dark:text-slate-400">{t('memory.injection.scanReady', { count: scanReadyCount, total: agentSources.length })}</span>
        <button type="button" onClick={onOpenCapture} className="ml-auto inline-flex items-center gap-1 text-xs font-medium text-violet-700 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-violet-500 dark:text-violet-300">{t('memory.injection.openCapture')}<ChevronRight size={13} /></button>
      </div>
      <section className="mt-6 rounded-xl border border-slate-200 bg-white p-5 dark:border-slate-800 dark:bg-slate-900 sm:p-6" aria-label={t('memory.injection.injectLabel')}>
        <div className="flex flex-wrap items-center gap-3">
          <span className="grid h-9 w-9 shrink-0 place-items-center rounded-xl bg-violet-500/10 text-violet-600 dark:text-violet-300"><Zap size={18} /></span>
          <div className="min-w-0 flex-1">
            <h2 className="text-sm font-semibold text-slate-700 dark:text-slate-200">{t('memory.injection.injectTitle')}</h2>
            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">{t('memory.injection.injectDesc')}</p>
          </div>
        </div>

        <div className="mt-5 border-t border-slate-100 pt-4 dark:border-slate-800">
          <div className="flex flex-wrap items-center gap-2">
            <Zap size={14} className="text-violet-600 dark:text-violet-300" />
            <h3 className="text-xs font-semibold text-slate-700 dark:text-slate-200">{t('memory.injection.hookInjectTitle')}</h3>
            <span className="text-xs text-slate-500 dark:text-slate-400">{t('memory.injection.hookInjectBadge')}</span>
          </div>
          <div className="mt-3 grid gap-2 border-t border-slate-100 pt-3 dark:border-slate-800">
            {agentSources.map(source => {
              const hook = hookStatusByAgent[source.id]
              const isDsh = source.id === 'dsh'
              const enabled = isDsh
                ? dshBridge?.installed === true && (dshBridge.features.injection ?? true)
                : injectEnabled(hook)
              const working = hookAction === source.id
              const scanAvailable = source.supports_transcript_scan && source.transcript_roots.some(root => root.exists)
              return <div key={source.id} className="grid gap-2 rounded-lg border border-slate-100 p-3 dark:border-slate-800 md:grid-cols-[minmax(110px,1fr)_minmax(0,1.7fr)_minmax(0,1.7fr)] md:items-center">
                <span className="text-sm font-medium text-slate-700 dark:text-slate-200">{source.label}</span>
                <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs"><span className="font-medium text-violet-700 dark:text-violet-300">{t('memory.injection.hookColumn')}</span>
                  {!source.supports_hooks ? <span className="text-slate-500">{t('memory.injection.hookUnavailable')}</span> : !hook && !isDsh ? <span className="text-slate-500">{t('memory.injection.statusChecking')}</span> : isDsh && !dshBridge ? <span className="text-slate-500">{t('memory.injection.statusChecking')}</span> : enabled ? <span className="inline-flex items-center gap-1 text-emerald-700 dark:text-emerald-300"><CheckCircle2 size={12} />{t('memory.injection.injectEnabled')}</span> : <><span className="text-slate-500 dark:text-slate-400">{t(isDsh ? 'memory.injection.bridgeNotInstalled' : 'memory.injection.injectDisabled')}</span><button type="button" onClick={() => { void (isDsh ? handleBridgeInstall() : handleHookInstall(source.id as HookAgentType, source.label)) }} disabled={working} className="rounded-md bg-violet-600 px-2 py-1 font-medium text-white hover:bg-violet-500 disabled:opacity-50">{working ? <Loader2 size={12} className="animate-spin motion-reduce:animate-none" /> : t(isDsh ? 'memory.injection.bridgeEnable' : 'memory.injection.enableInject')}</button></>}
                </div>
                <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs"><span className="font-medium text-sky-700 dark:text-sky-300">{t('memory.injection.scanColumn')}</span>
                  {source.supports_transcript_scan ? <><span className={source.scan_enabled && scanAvailable ? 'text-emerald-700 dark:text-emerald-300' : 'text-slate-500 dark:text-slate-400'}>{t(source.scan_enabled ? (scanAvailable ? 'memory.capture.scanEnabled' : 'memory.capture.scanMissing') : 'memory.capture.scanDisabled')}</span><button type="button" role="switch" aria-checked={source.scan_enabled} aria-label={t('memory.capture.localScanFor', { label: source.label })} onClick={() => { void handleScanToggle(source.id, !source.scan_enabled) }} disabled={scanAction !== null} className={`relative ml-auto h-5 w-9 rounded-full transition-colors disabled:opacity-50 ${source.scan_enabled ? 'bg-sky-600' : 'bg-slate-300 dark:bg-slate-600'}`}><span className="absolute top-0.5 h-4 w-4 rounded-full bg-white transition-all" style={{ left: source.scan_enabled ? '18px' : '2px' }} /></button></> : <span className="text-slate-500">{t('memory.capture.scanUnavailable')}</span>}
                </div>
              </div>
            })}
          </div>
          <p className="mt-2 text-xs leading-4 text-slate-500 dark:text-slate-400">{t('memory.injection.hookInjectNote')}</p>
        </div>

        <div className="mt-5 border-t border-slate-100 pt-4 dark:border-slate-800">
          <div className="flex flex-wrap items-center gap-2">
            <Server size={14} className="text-indigo-600 dark:text-indigo-300" />
            <h3 className="text-xs font-semibold text-slate-700 dark:text-slate-200">{t('memory.injection.mcpInjectTitle')}</h3>
            <span className="text-xs text-slate-500 dark:text-slate-400">{t('memory.injection.mcpInjectBadge')}</span>
          </div>
          <div className="mt-3 grid gap-2 border-t border-slate-100 pt-3 dark:border-slate-800">
            {agentSources.map(source => {
              const mcpTargets = mcpTargetsBySource[source.id] ?? []
              return <div key={source.id} className="grid gap-2 rounded-lg border border-slate-100 p-3 dark:border-slate-800 md:grid-cols-[minmax(110px,1fr)_minmax(0,3.4fr)] md:items-center">
                <span className="text-sm font-medium text-slate-700 dark:text-slate-200">{source.label}</span>
                <div className="flex min-w-0 flex-col gap-1.5 text-xs">
                  {mcpTargets.length === 0 && <span className="text-slate-500">{t('memory.injection.mcpUnavailable')}</span>}
                  {mcpTargets.map(mcpTarget => {
                    const mcpConfigured = memoryMcp[mcpTarget as keyof typeof memoryMcp]?.installed ?? false
                    return <div key={mcpTarget} className="flex min-w-0 flex-wrap items-center gap-2">
                      <span className="text-slate-500 dark:text-slate-400">{mcpTargetLabel[mcpTarget]}</span>
                      {mcpConfigured
                        ? <>
                            <span className="inline-flex items-center gap-1 text-emerald-700 dark:text-emerald-300"><CheckCircle2 size={12} />{t('memory.injection.mcpReady')}</span>
                            <button type="button" onClick={() => { void handleMcpToggle(mcpTarget, mcpTargetLabel[mcpTarget], false) }} disabled={mcpAction !== null} className="ml-auto rounded-md border border-slate-300 px-2 py-1 font-medium text-slate-600 hover:bg-slate-50 disabled:opacity-50 dark:border-slate-600 dark:text-slate-300 dark:hover:bg-slate-700">{mcpAction === mcpTarget ? <Loader2 size={12} className="animate-spin motion-reduce:animate-none" /> : t('memory.injection.mcpDisable')}</button>
                          </>
                        : <>
                            <span className="text-slate-500 dark:text-slate-400">{t('memory.injection.mcpNotReady')}</span>
                            <button type="button" onClick={() => { void handleMcpToggle(mcpTarget, mcpTargetLabel[mcpTarget], true) }} disabled={mcpAction !== null} className="ml-auto rounded-md bg-indigo-600 px-2 py-1 font-medium text-white hover:bg-indigo-500 disabled:opacity-50">{mcpAction === mcpTarget ? <Loader2 size={12} className="animate-spin motion-reduce:animate-none" /> : t('memory.injection.mcpEnable')}</button>
                          </>}
                    </div>
                  })}
                </div>
              </div>
            })}
          </div>
          <p className="mt-2 text-xs leading-4 text-slate-500 dark:text-slate-400">{t('memory.injection.mcpInjectNote')}</p>
        </div>

      </section>

      <section className="mt-6 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-5 sm:p-6" aria-label={t('memory.injection.cloudMcp.title')}>
        <div className="flex flex-wrap items-start gap-3">
          <span className="grid h-9 w-9 shrink-0 place-items-center rounded-xl bg-[var(--app-accent-soft)] text-[var(--app-accent)]"><Cloud size={18} aria-hidden="true" /></span>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-sm font-semibold text-[var(--app-text)]">{t('memory.injection.cloudMcp.title')}</h2>
              <span className={`inline-flex items-center gap-1.5 rounded-lg border px-2 py-0.5 text-xs font-medium ${cloudMcpStyle.pill}`}>
                <span className={`h-1.5 w-1.5 rounded-full ${cloudMcpStyle.dot}`} aria-hidden="true" />
                {t(`cloudVaultStatus.mcpShort.${cloudMcpState}`)}
              </span>
              {cloudMcp?.protocol_version && (
                <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--app-secondary)]">
                  MCP {cloudMcp.protocol_version}
                </span>
              )}
              {cloudMcp?.latency_ms !== null && cloudMcp?.latency_ms !== undefined && (
                <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 font-mono text-[11px] tabular-nums text-[var(--app-secondary)]">
                  {t('memory.cloudCard.latencyMs', { ms: cloudMcp.latency_ms })}
                </span>
              )}
              {cloudMcp?.server_version && (
                <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--app-secondary)]">
                  v{cloudMcp.server_version}
                </span>
              )}
              {cloudMcp?.semantic_search_enabled === true && (
                <span className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--app-accent)]">
                  {t('cloudVaultStatus.capSemantic')}
                </span>
              )}
              {cloudMcp?.oauth_enabled === true && (
                <span className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--app-accent)]">
                  {t('cloudVaultStatus.capOAuth')}
                </span>
              )}
            </div>
            <p className="mt-1 text-xs leading-5 text-[var(--app-secondary)]">{t('memory.injection.cloudMcp.desc')}</p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {cloudStatus?.configured && cloudStatus.enabled && (
              <button
                type="button"
                disabled={cloudProbing}
                onClick={() => { void runCloudProbe({ force: true }) }}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                {cloudProbing ? <Loader2 size={13} className="animate-spin motion-reduce:animate-none" /> : <RefreshCw size={13} />}
                {t('memory.injection.cloudMcp.recheck')}
              </button>
            )}
            {onOpenCloudSettings && (
              <button
                type="button"
                onClick={onOpenCloudSettings}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
              >
                <Settings2 size={13} />
                {t('memory.injection.cloudMcp.openSettings')}
              </button>
            )}
          </div>
        </div>

        <div className="mt-4 border-t border-[var(--app-stroke)] pt-4 text-xs">
          {!cloudStatus?.configured ? (
            <p className="text-[var(--app-secondary)]">{t('memory.injection.cloudMcp.unconfigured')}</p>
          ) : !cloudStatus.enabled ? (
            <p className="text-[var(--app-secondary)]">{t('memory.injection.cloudMcp.disabled')}</p>
          ) : cloudKind !== 'server' ? (
            <p className="text-[var(--app-secondary)]">{t('memory.injection.cloudMcp.notServer', { target: t(cloudKindLabelKey(cloudKind)) })}</p>
          ) : (
            <div className="space-y-3">
              <div className={`rounded-lg border px-3 py-2 ${
                cloudMcpState === 'online'
                  ? 'border-emerald-500/25 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
                  : cloudMcpState === 'auth_error' || cloudMcpState === 'offline'
                    ? 'border-red-500/25 bg-red-500/10 text-red-700 dark:text-red-300'
                    : cloudMcpState === 'zero_knowledge' || cloudMcpState === 'unsupported'
                      ? 'border-amber-500/25 bg-amber-500/10 text-amber-800 dark:text-amber-200'
                      : 'border-[var(--app-stroke)] bg-[var(--app-layer)] text-[var(--app-secondary)]'
              }`}>
                {cloudHost && <span className="mr-2 font-mono font-semibold">{cloudHost}</span>}
                {cloudMcpState === 'online'
                  ? t('memory.injection.cloudMcp.modeManaged')
                  : cloudMcpState === 'auth_error'
                    ? (cloudProbe?.cloud_mcp_decrypt_ok === false
                        ? t('memory.injection.cloudMcp.modeMismatch')
                        : `${t('cloudVaultStatus.mcpLabel.auth_error')}${cloudMcp?.error ? ` · ${cloudMcp.error}` : ''}`)
                    : cloudMcpState === 'zero_knowledge'
                      ? t('memory.injection.cloudMcp.modeZeroKnowledge')
                      : cloudMcpState === 'unsupported'
                        ? t('settings.cloudVault.diag.mcpUnsupportedDesc', { detail: cloudMcp?.error ?? 'HTTP 404' })
                        : cloudMcpState === 'offline'
                          ? `${t('cloudVaultStatus.mcpLabel.offline')}${cloudMcp?.error ? ` · ${cloudMcp.error}` : ''}`
                          : t('memory.injection.cloudMcp.modePending')}
              </div>

              {cloudMcp && cloudMcp.tools.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="text-[11px] font-medium text-[var(--app-secondary)]">
                    {t('mcpLibrary.cloudMemoryMcpTools', { count: cloudMcp.tools.length })}
                  </span>
                  {cloudMcp.tools.map((tool) => (
                    <code key={tool} className="rounded border border-[var(--app-stroke)] bg-[var(--app-layer)] px-1.5 py-0.5 text-[11px] text-[var(--app-text)]">
                      {tool}
                    </code>
                  ))}
                </div>
              )}

              {cloudEndpoints && (
                <div className="grid gap-2">
                  <div className="flex flex-wrap items-center gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2">
                    <span className="min-w-44 font-medium text-[var(--app-text)]">{t('memory.injection.cloudMcp.mcpEndpoint')}</span>
                    <code className="min-w-0 flex-1 truncate rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] text-[var(--app-text)]" title={cloudEndpoints.mcpUrl}>{cloudEndpoints.mcpUrl}</code>
                    <button type="button" onClick={() => { void handleCloudCopy('mcp', cloudEndpoints.mcpUrl) }} className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1 font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]">
                      {copiedCloudKey === 'mcp' ? <Check size={12} className="text-emerald-600" /> : <Copy size={12} />}
                      {copiedCloudKey === 'mcp' ? t('common.copied') : t('common.copy')}
                    </button>
                  </div>
                  <div className="flex flex-wrap items-center gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2">
                    <span className="min-w-44 font-medium text-[var(--app-text)]">{t('memory.injection.cloudMcp.restEndpoint')}</span>
                    <code className="min-w-0 flex-1 truncate rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] text-[var(--app-text)]" title={cloudEndpoints.contextUrl}>{cloudEndpoints.contextUrl}</code>
                    <button type="button" onClick={() => { void handleCloudCopy('rest', cloudEndpoints.contextUrl) }} className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1 font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]">
                      {copiedCloudKey === 'rest' ? <Check size={12} className="text-emerald-600" /> : <Copy size={12} />}
                      {copiedCloudKey === 'rest' ? t('common.copied') : t('common.copy')}
                    </button>
                  </div>
                  <div className="flex flex-wrap items-start gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2">
                    <span className="min-w-44 pt-0.5 font-medium text-[var(--app-text)]">{t('memory.injection.cloudMcp.systemPrompt')}</span>
                    <p className="min-w-0 flex-1 leading-5 text-[var(--app-secondary)]">{cloudPrompt}</p>
                    <button type="button" onClick={() => { void handleCloudCopy('prompt', cloudPrompt) }} className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1 font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]">
                      {copiedCloudKey === 'prompt' ? <Check size={12} className="text-emerald-600" /> : <Copy size={12} />}
                      {copiedCloudKey === 'prompt' ? t('common.copied') : t('common.copy')}
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}
          <p className="mt-3 text-[11px] text-[var(--app-secondary)]">{t('memory.injection.cloudMcp.deployHint')}</p>
        </div>
      </section>

      <section className="mt-6 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-5 sm:p-6" aria-label={t('memory.injection.writeControl.title')}>
        <div className="flex flex-wrap items-start gap-3">
          <span className="grid h-9 w-9 shrink-0 place-items-center rounded-xl bg-[var(--app-accent-soft)] text-[var(--app-accent)]"><PenLine size={17} aria-hidden="true" /></span>
          <div className="min-w-0 flex-1">
            <h2 className="text-sm font-semibold text-[var(--app-text)]">{t('memory.injection.writeControl.title')}</h2>
            <p className="mt-1 text-xs leading-5 text-[var(--app-secondary)]">{t('memory.injection.writeControl.desc')}</p>
          </div>
          <div className="flex flex-wrap items-center gap-2 text-xs">
            <span className="text-[var(--app-secondary)]">{t('memory.injection.writeControl.policyLabel')}</span>
            <div className="inline-flex rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-0.5" role="group" aria-label={t('memory.injection.writeControl.policyLabel')}>
              {([
                ['direct', 'memory.injection.writeControl.policyDirect'],
                ['review', 'memory.injection.writeControl.policyReview'],
                ['disabled', 'memory.injection.writeControl.policyDisabled'],
              ] as const).map(([value, labelKey]) => (
                <button
                  key={value}
                  type="button"
                  aria-pressed={writePolicy === value}
                  disabled={writePolicyBusy}
                  onClick={() => { void handlePolicyChange(value) }}
                  className={`rounded-md px-2.5 py-1 text-xs font-medium transition disabled:opacity-50 ${
                    writePolicy === value
                      ? 'bg-[var(--app-surface)] text-[var(--app-accent)] shadow-sm'
                      : 'text-[var(--app-secondary)] hover:text-[var(--app-text)]'
                  }`}
                >
                  {t(labelKey)}
                </button>
              ))}
            </div>
          </div>
        </div>

        {writeQueue.length > 0 && (
          <div className="mt-4 border-t border-[var(--app-stroke)] pt-4">
            <h3 className="text-xs font-semibold text-[var(--app-text)]">
              {t('memory.injection.writeControl.pendingTitle', { count: writeQueue.length })}
            </h3>
            <div className="mt-2 space-y-2">
              {writeQueue.map((item) => {
                const busy = queueBusyId === item.id
                return (
                  <div key={item.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className={`rounded px-1.5 py-0.5 font-medium ${
                        item.action === 'forget'
                          ? 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                          : 'bg-[var(--app-accent-soft)] text-[var(--app-accent)]'
                      }`}>
                        {t(item.action === 'forget' ? 'memory.injection.writeControl.actionForget' : 'memory.injection.writeControl.actionSave')}
                      </span>
                      <span className="rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--app-secondary)]">
                        {item.scope.toUpperCase()}
                      </span>
                      <span className="font-medium text-[var(--app-text)]">{activityClient(item.client_name, t)}</span>
                      <span className="text-[var(--app-secondary)]">{displayFullTime(item.created_at)}</span>
                      <div className="ml-auto flex items-center gap-1.5">
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => { void handleQueueResolve(item.id, false) }}
                          className="rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1 font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] disabled:opacity-50"
                        >
                          {t('memory.injection.writeControl.reject')}
                        </button>
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => { void handleQueueResolve(item.id, true) }}
                          className="inline-flex items-center gap-1 rounded-md bg-blue-600 px-2.5 py-1 font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                        >
                          {busy ? <Loader2 size={11} className="animate-spin motion-reduce:animate-none" /> : null}
                          {t('memory.injection.writeControl.approve')}
                        </button>
                      </div>
                    </div>
                    <p className="mt-2 whitespace-pre-wrap break-words text-[var(--app-text)]">{item.content}</p>
                    {item.reason && (
                      <p className="mt-1 text-[11px] text-[var(--app-secondary)]">
                        {t('memory.injection.reasonPrefix')}{item.reason}
                      </p>
                    )}
                  </div>
                )
              })}
            </div>
          </div>
        )}
      </section>

      <section className="mt-6 rounded-xl border border-slate-200 bg-white p-5 dark:border-slate-800 dark:bg-slate-900 sm:p-6" aria-label={t('memory.injection.summaryLabel')}>
        <h2 className="text-sm font-semibold text-slate-700 dark:text-slate-200">{t('memory.injection.summaryTitle')}</h2>
        <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">{t('memory.injection.summaryDesc')}</p>
        {memoryInjectionStats.length > 0 ? (
          <div className="mt-5 border-t border-slate-100 pt-4 dark:border-slate-800" aria-label={t('memory.injection.statsLabel')}>
            <div className="flex items-center gap-1.5 text-xs font-semibold text-slate-600 dark:text-slate-300">
              <Gauge size={13} className="text-indigo-500" />
              {t('memory.injection.statsTitle')}
            </div>
            <div className="mt-2 divide-y divide-slate-100 dark:divide-slate-800">
              {memoryInjectionStats.map((row) => {
                const promptTurns = row.prompt_injections + row.prompt_skips
                const gateRate = promptTurns > 0 ? `${Math.round((row.prompt_skips / promptTurns) * 100)}%` : null
                const estTokens = Math.round(row.injected_chars / 3)
                return <div key={row.client_name} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2 text-xs text-slate-600 dark:text-slate-300">
                  <span className="min-w-28 font-medium text-slate-700 dark:text-slate-200">{activityClient(row.client_name, t)}</span>
                  <span title={t('memory.injection.statsSessionTitle')}>{t('memory.injection.statsSessionStart', { count: row.session_injections })}</span>
                  <span title={t('memory.injection.statsPromptTitle')}>{t('memory.injection.statsPrompt', { count: row.prompt_injections })}</span>
                  <span title={t('memory.injection.statsSkippedTitle')}>{t('memory.injection.statsSkipped', { count: row.prompt_skips })}</span>
                  {gateRate && <span className="rounded bg-emerald-500/10 px-1.5 py-0.5 text-emerald-700 dark:text-emerald-300" title={t('memory.injection.statsGateTitle')}>{t('memory.injection.statsGateRate', { rate: gateRate })}</span>}
                  <span className="ml-auto font-mono tabular-nums text-slate-500 dark:text-slate-400" title={t('memory.injection.statsCharsTitle', { chars: row.injected_chars.toLocaleString() })}>≈{estTokens.toLocaleString()} tokens</span>
                </div>
              })}
            </div>
            <p className="mt-2 text-xs leading-4 text-slate-500">{t('memory.injection.statsNote')}</p>
          </div>
        ) : <p className="mt-5 border-t border-slate-100 pt-4 text-xs text-slate-500 dark:border-slate-800 dark:text-slate-400">{t('memory.injection.statsEmpty')}</p>}
        {([
          { key: 'hook', title: t('memory.injection.hookLogTitle'), logs: hookLogs },
          { key: 'mcp', title: t('memory.injection.mcpLogTitle'), logs: mcpLogs },
        ] as const).map(({ key, title, logs }) => (
          <div key={key} className="mt-6">
            <h3 className="text-xs font-semibold text-slate-600 dark:text-slate-300">{title}</h3>
            <div className="mt-3 divide-y divide-slate-100 border-t border-slate-100 dark:divide-slate-800 dark:border-slate-800">
              {logs.length === 0
                ? <p className="rounded-md bg-slate-50 px-2.5 py-2 text-xs text-slate-500 dark:bg-slate-900/40 dark:text-slate-400">{t('memory.injection.summaryEmpty')}</p>
                : logs.slice(0, logsExpanded ? logs.length : SUMMARY_PREVIEW_COUNT).map((log) => {
                  const { label, message, text } = memoryActivity(log, t)
                  const expanded = expandedLogId === log.id
                  const row = <>
                    <span className="tabular-nums text-slate-500">{displayFullTime(log.occurred_at)}</span>
                    <span className="font-medium text-slate-700 dark:text-slate-200">{activityClient(log.client_name, t)}</span>
                    <span className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 ${key === 'hook'
                      ? 'bg-violet-500/10 text-violet-700 dark:text-violet-300' : 'bg-sky-500/10 text-sky-700 dark:text-sky-300'}`}>
                      {key === 'hook' && <Zap size={11} aria-hidden="true" />}{label}
                    </span>
                    <span className={`ml-auto ${log.success ? 'text-emerald-700 dark:text-emerald-300' : 'text-amber-700 dark:text-amber-300'}`}>{message}</span>
                  </>
                  const writeMeta = key === 'mcp' && log.success && (log.tool_name === 'save_memory' || log.tool_name === 'save_user_memory' || log.tool_name === 'forget_memory')
                    ? parseWriteLogMeta(log.detail)
                    : null
                  const canUndo = !handledLogIds.has(log.id) && (log.tool_name === 'save_memory' || log.tool_name === 'save_user_memory') && writeMeta?.status === 'created' && Boolean(writeMeta.id)
                  const canRestore = !handledLogIds.has(log.id) && log.tool_name === 'forget_memory' && writeMeta?.status === 'forgotten' && Boolean(writeMeta.deleted_content)
                  return <div key={log.id}>
                    {text ? <button type="button" aria-expanded={expanded} onClick={() => setExpandedLogId(expanded ? null : log.id)}
                      className={`${activityRow} transition hover:bg-slate-100 dark:hover:bg-slate-800/60`}>
                      {row}<span className="shrink-0 text-slate-500">{t(expanded ? 'memory.injection.collapse' : 'memory.injection.expandFull')}</span>
                    </button> : <div className={activityRow}>{row}</div>}
                    {(canUndo || canRestore) && (
                      <div className="mx-2.5 mb-2 flex items-center gap-2">
                        {canUndo && writeMeta?.id && (
                          <button
                            type="button"
                            disabled={undoBusyLogId !== null}
                            onClick={() => { void handleUndoWrite(log.id, writeMeta.id!) }}
                            className="inline-flex items-center gap-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] disabled:opacity-50"
                          >
                            {undoBusyLogId === log.id ? <Loader2 size={11} className="animate-spin motion-reduce:animate-none" /> : <RotateCcw size={11} />}
                            {t('memory.injection.writeControl.undoWrite')}
                          </button>
                        )}
                        {canRestore && writeMeta && (
                          <button
                            type="button"
                            disabled={undoBusyLogId !== null}
                            onClick={() => { void handleRestoreForgotten(log.id, writeMeta) }}
                            className="inline-flex items-center gap-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--app-accent)] hover:bg-[var(--app-hover)] disabled:opacity-50"
                          >
                            {undoBusyLogId === log.id ? <Loader2 size={11} className="animate-spin motion-reduce:animate-none" /> : <RotateCcw size={11} />}
                            {t('memory.injection.writeControl.restoreMemory')}
                          </button>
                        )}
                      </div>
                    )}
                    {expanded && text && <p className="mx-2.5 mb-2 max-h-72 overflow-auto whitespace-pre-wrap break-words rounded border border-slate-200 bg-white p-2.5 text-xs leading-5 text-slate-700 dark:border-slate-700 dark:bg-slate-950/40 dark:text-slate-200">{text}</p>}
                  </div>
                })}
              {logs.length > SUMMARY_PREVIEW_COUNT && (
                <button type="button" onClick={() => setLogsExpanded(!logsExpanded)}
                  className="mt-1 inline-flex items-center gap-1 rounded-md border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-600 transition hover:bg-slate-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-blue-500 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800">
                  {logsExpanded ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
                  {logsExpanded ? t('memory.injection.collapseAll') : t('memory.injection.expandAll', { count: logs.length })}
                </button>
              )}
            </div>
          </div>
        ))}
      </section>
    </div>
  </div>
})
