import { TARGETS, targetOf } from '../features/mcp/targets'
import { EquipmentProfiles, EquipmentProfilesButton } from '../features/equipment/EquipmentProfiles'
import { AddEditDialog } from '../features/mcp/components/AddEditDialog'
import { EquipDialog } from '../features/mcp/components/EquipDialog'
import { ImportDialog } from '../features/mcp/components/ImportDialog'
import { ConfigurationArbitrationDialog } from '../features/mcp/components/ConfigurationArbitrationDialog'
import { ClaudeDesktopConfigSelector } from '../features/mcp/components/ClaudeDesktopConfigSelector'
import { McpToolsSection, type McpToolDiscoveryRequest } from '../features/mcp/components/McpToolsSection'
import { McpCallsSection } from '../features/mcp/components/McpCallsSection'
import { McpErrorsSection, type McpErrorScopeRequest } from '../features/mcp/components/McpErrorsSection'
import { MemoryMcpBridgeCards } from '../features/mcp/components/MemoryMcpBridgeCards'
import { mcpApi } from '../api/mcp'
import { listen } from '@tauri-apps/api/event'

import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { useTranslation } from 'react-i18next'
import { useConfirmDialog } from '../components/ConfirmDialog'
import { ErrorRecovery } from '../components/ErrorRecovery'
import { Plug, Plus, Download, RefreshCw, Search, Trash2, Pencil, Loader2, Terminal, Globe, X, Check, Activity, ChevronRight } from 'lucide-react'
import { useMcpStore, useMcpFields } from '../store/mcpStore'
import { useCloudVaultStore } from '../store/cloudVaultStore'
import type { McpDashboardStats, McpCatalogEntry } from '../types/mcp'

/** 装备目标：id 与后端 MemoryMcpTarget 一致；remote 标记该目标支持 SSE/HTTP。
 * CLI 与 Desktop 是独立安装的目标，全部独立展示。 */


// ── 主页面 ────────────────────────────────────────────────────────────────────

type McpSection = 'services' | 'tools' | 'calls' | 'errors'

export const McpLibrary = memo(function McpLibrary({ active = true, section = 'services', onSectionChange, onOpenCloudSettings }: {
  active?: boolean
  section?: McpSection
  onSectionChange?: (section: McpSection) => void
  onOpenCloudSettings?: () => void
}) {
  const { t, i18n } = useTranslation()
  const { confirm, confirmDialog } = useConfirmDialog()
  const [equipmentOpen, setEquipmentOpen] = useState(false)
  useEffect(() => { setEquipmentOpen(false) }, [section])
  const { mcpCatalog, mcpStatuses, mcpObservationStatuses, mcpObservationError, mcpStatusError: statusError, mcpStatusState, loadMcpCatalog, checkMcpStatuses, loadMcpObservationStatuses, setMcpObservation, dshBridge, loadDshBridge, setDshBridge, setDshBridgeFeatures, refreshMcpCallObservations, deleteMcpEntry, checkMemoryMcp, checkMemoryMcpRuntime } = useMcpFields('mcpCatalog', 'mcpStatuses', 'mcpObservationStatuses', 'mcpObservationError', 'mcpStatusError', 'mcpStatusState', 'loadMcpCatalog', 'checkMcpStatuses', 'loadMcpObservationStatuses', 'setMcpObservation', 'dshBridge', 'loadDshBridge', 'setDshBridge', 'setDshBridgeFeatures', 'refreshMcpCallObservations', 'deleteMcpEntry', 'checkMemoryMcp', 'checkMemoryMcpRuntime')

  const [dashboardStats, setDashboardStats] = useState<McpDashboardStats | null>(null)
  const [dashboardError, setDashboardError] = useState(false)
  const dashboardRequestId = useRef(0)
  const [booting, setBooting] = useState(true)
  const [loading, setLoading] = useState(false)
  const [notice, setNotice] = useState('')
  const [query, setQuery] = useState('')
  const [addOpen, setAddOpen] = useState(false)
  const [editing, setEditing] = useState<McpCatalogEntry | null>(null)
  const [equipping, setEquipping] = useState<McpCatalogEntry | null>(null)
  const [importOpen, setImportOpen] = useState(false)
  const [arbitrating, setArbitrating] = useState<{ name: string; agent?: string } | null>(null)
  const [loadError, setLoadError] = useState('')
  const [migrationNotices, setMigrationNotices] = useState<string[]>([])
  const [configBusy, setConfigBusy] = useState(false)
  const [busyObservation, setBusyObservation] = useState<string | null>(null)
  const [busyDshObservation, setBusyDshObservation] = useState(false)
  const [observationNotice, setObservationNotice] = useState<{ message: string; tone: 'success' | 'warning' | 'error' } | null>(null)
  const [busyAssignment, setBusyAssignment] = useState<string | null>(null)
  const [expandedObservations, setExpandedObservations] = useState<string[]>([])
  const [expandedAssignments, setExpandedAssignments] = useState<string[]>([])
  const [callsRefreshToken, setCallsRefreshToken] = useState(0)
  const [toolDiscoveryRequest, setToolDiscoveryRequest] = useState<McpToolDiscoveryRequest | null>(null)
  const [errorScopeRequest, setErrorScopeRequest] = useState<McpErrorScopeRequest | null>(null)
  const operationOpen = addOpen || editing !== null || equipping !== null || importOpen || arbitrating !== null

  const loadDashboard = useCallback(async () => {
    const requestId = ++dashboardRequestId.current
    try {
      const stats = await mcpApi.telemetryMcpDashboard()
      if (requestId !== dashboardRequestId.current) return
      setDashboardStats(stats)
      setDashboardError(false)
    } catch {
      if (requestId === dashboardRequestId.current) setDashboardError(true)
    }
  }, [])

  const refreshAll = useCallback(async () => {
    setLoading(true)
    setLoadError('')
    try {
      await loadMcpCatalog()
      try {
        setMigrationNotices(await mcpApi.mcpCatalogMigrationReport())
      } catch {
        setMigrationNotices([])
      }
      // Status failures stay independent from catalog availability.
      await Promise.all([
        checkMcpStatuses().catch(() => {}),
        loadMcpObservationStatuses().catch(() => {}),
        loadDshBridge().catch(() => {}),
        loadDashboard(),
        checkMemoryMcp().catch(() => {}),
        checkMemoryMcpRuntime().catch(() => {}),
        useCloudVaultStore.getState().refreshStatus().then((st) => {
          if (st?.configured && st.enabled && st.kind === 'server') {
            return useCloudVaultStore.getState().runProbe({ silent: true })
          }
          return null
        }).catch(() => {}),
      ])
      setCallsRefreshToken(n => n + 1)
      // Import the historical baseline in the background on first use. The
      // backend marker makes subsequent visits a cheap no-op.
      void refreshMcpCallObservations().then(result => {
        if (result.imported) {
          void loadDashboard()
          setCallsRefreshToken(n => n + 1)
        }
      }).catch(() => {})
    } catch (error) {
      setLoadError(String(error))
    } finally {
      setLoading(false)
      setBooting(false)
    }
  }, [loadMcpCatalog, checkMcpStatuses, loadMcpObservationStatuses, loadDshBridge, refreshMcpCallObservations, checkMemoryMcp, checkMemoryMcpRuntime, loadDashboard])

  const refreshAfterConfigChange = useCallback(async () => {
    useMcpStore.getState().invalidateMcpStatuses()
    await refreshAll()
  }, [refreshAll])

  // Re-entering the one management view reloads the shared catalog.
  useEffect(() => {
    if (active) void refreshAll()
  }, [active, refreshAll])

  useEffect(() => {
    if (!active || section === 'tools') return
    let disposed = false
    let polling = false
    let eventTimer: ReturnType<typeof setTimeout> | undefined
    const refreshLive = async () => {
      if (disposed || polling || document.visibilityState !== 'visible') return
      polling = true
      try {
        await Promise.all([
          loadDashboard(),
          ...(section === 'services' ? [loadMcpObservationStatuses().catch(() => []), loadDshBridge().catch(() => {})] : []),
        ])
      } finally { polling = false }
    }
    const timer = window.setInterval(() => { void refreshLive() }, 15000)
    const unlisten = listen('telemetry-updated', () => {
      if (disposed || eventTimer !== undefined) return
      eventTimer = setTimeout(() => { eventTimer = undefined; void refreshLive() }, 750)
    }).catch(() => () => {})
    return () => {
      disposed = true
      window.clearInterval(timer)
      if (eventTimer !== undefined) clearTimeout(eventTimer)
      void unlisten.then(stop => stop())
    }
  }, [active, section, loadDashboard, loadMcpObservationStatuses, loadDshBridge])

  useEffect(() => {
    if (!notice) return
    const timer = window.setTimeout(() => setNotice(''), 6000)
    return () => window.clearTimeout(timer)
  }, [notice])

  const visible = useMemo(() => {
    const keyword = query.trim().toLowerCase()
    if (!keyword) return mcpCatalog
    return mcpCatalog.filter((entry) =>
      entry.name.toLowerCase().includes(keyword)
      || entry.description.toLowerCase().includes(keyword))
  }, [mcpCatalog, query])

  const remoteServices = mcpCatalog.filter(entry => entry.transport === 'sse' || entry.transport === 'http').length
  const confirmedCalls7d = (dashboardStats?.successful_calls_7d ?? 0) + (dashboardStats?.failed_calls_7d ?? 0)
  const failureRate7d = confirmedCalls7d > 0 ? (dashboardStats?.failed_calls_7d ?? 0) / confirmedCalls7d : null
  const healthScore = failureRate7d === null ? '—' : `${((1 - failureRate7d) * 100).toFixed(1)}%`
  const unhealthyTools = dashboardError ? [] : dashboardStats?.high_failure_tools ?? []
  const healthDateFormat = new Intl.DateTimeFormat(i18n.language, { year: 'numeric', month: '2-digit', day: '2-digit' })
  const healthDatesValid = !!dashboardStats && Number.isFinite(Date.parse(dashboardStats.health_start_at)) && Number.isFinite(Date.parse(dashboardStats.health_end_at))
  const healthWindow = dashboardStats && healthDatesValid
    ? `${healthDateFormat.format(new Date(dashboardStats.health_start_at))} – ${healthDateFormat.format(new Date(dashboardStats.health_end_at))}`
    : ''
  const healthWindowDetail = dashboardStats && healthDatesValid
    ? `${new Date(dashboardStats.health_start_at).toLocaleString(i18n.language)} – ${new Date(dashboardStats.health_end_at).toLocaleString(i18n.language)}`
    : undefined

  const showToolFailures = useCallback((server: string, tool: string, window: { start: string; end: string } | null = null) => {
    setErrorScopeRequest(prev => ({ server, tool, window, nonce: (prev?.nonce ?? 0) + 1 }))
    onSectionChange?.('errors')
  }, [onSectionChange])

  const statusOf = useCallback((name: string, agent: string) =>
    mcpStatuses.find((s) => s.name === name && s.agent === agent), [mcpStatuses])
  const observationOf = useCallback((name: string, agent: string) =>
    mcpObservationStatuses.find((status) => status.name === name && status.agent === (agent === 'codex_desktop' ? 'codex_cli' : agent)), [mcpObservationStatuses])
  const dshBridgeInstalled = dshBridge?.installed ?? false
  const dshObservationEnabled = dshBridgeInstalled && (dshBridge?.features.observation ?? true)

  async function changeAssignment(entry: McpCatalogEntry, agent: string, assigned: boolean, repair = false) {
    setBusyAssignment(`${entry.name}:${agent}`)
    try {
      if (assigned) {
        const observed = observationOf(entry.name, agent)
        if (observed && !['off', 'unsupported'].includes(observed.state)) {
          await setMcpObservation(entry.name, agent, false)
        }
        if (repair) await useMcpStore.getState().equipMcp(entry.name, agent)
        else await useMcpStore.getState().unequipMcp(entry.name, agent)
      } else {
        await useMcpStore.getState().equipMcp(entry.name, agent)
      }
      setNotice(t(assigned && !repair ? 'mcpLibrary.oneClickUninstalled' : 'mcpLibrary.oneClickConfigured', {
        name: entry.name, agent: targetOf(agent)?.label ?? agent,
      }))
    } catch (error) {
      setObservationNotice({ tone: 'error', message: String(error) })
    } finally {
      setBusyAssignment(null)
    }
  }

  async function toggleObservation(name: string, agent: string, enabled: boolean) {
    setBusyObservation(`${name}:${agent === 'codex_desktop' ? 'codex_cli' : agent}`)
    setObservationNotice(null)
    try {
      const result = await setMcpObservation(name, agent, enabled)
      const healthy = enabled
        ? ['awaiting_connection', 'observing', 'fallback'].includes(result.state)
        : result.state === 'off'
      setObservationNotice({
        tone: !healthy ? 'error' : result.state === 'fallback' ? 'warning' : 'success',
        message: healthy
          ? t(enabled && result.state === 'fallback' ? 'mcpLibrary.observationFallbackNotice' : enabled ? 'mcpLibrary.observationEnabledNotice' : 'mcpLibrary.observationDisabledNotice', {
              agent: targetOf(agent)?.label ?? agent,
              state: t(`mcpLibrary.observationState.${result.state}`),
            })
          : t('mcpLibrary.observationIncomplete', { state: t(`mcpLibrary.observationState.${result.state}`) }),
      })
    } catch (error) {
      setObservationNotice({ tone: 'error', message: t('mcpLibrary.observationFailed', { error: String(error) }) })
      await loadMcpObservationStatuses().catch(() => {})
    } finally {
      setBusyObservation(null)
    }
  }

  /** 一键“卸载重装”观测：先还原直连配置，再以最新入口与观测组件重建 assignment。 */
  async function repairObservation(name: string, agent: string) {
    setBusyObservation(`${name}:${agent === 'codex_desktop' ? 'codex_cli' : agent}`)
    setObservationNotice(null)
    try {
      await setMcpObservation(name, agent, false)
      const result = await setMcpObservation(name, agent, true)
      const healthy = ['awaiting_connection', 'observing'].includes(result.state)
      setObservationNotice({
        tone: healthy ? 'success' : 'warning',
        message: healthy
          ? t('mcpLibrary.observationRepairedNotice', { agent: targetOf(agent)?.label ?? agent })
          : t('mcpLibrary.observationIncomplete', { state: t(`mcpLibrary.observationState.${result.state}`) }),
      })
    } catch (error) {
      setObservationNotice({ tone: 'error', message: t('mcpLibrary.observationFailed', { error: String(error) }) })
    } finally {
      setBusyObservation(null)
      await loadMcpObservationStatuses().catch(() => {})
    }
  }

  async function reconfigureAfterArgumentError(entry: McpCatalogEntry) {
    setConfigBusy(true)
    setObservationNotice(null)
    try {
      // Automatic recovery may have completed since the last poll. Disabling
      // an already direct target is idempotent; retry remaining managed ones.
      const observedAgents = [...new Set(mcpObservationStatuses
        .filter(status => status.name === entry.name && !['off', 'unsupported', 'configuration_required'].includes(status.state))
        .map(status => status.agent))]
      for (const agent of observedAgents) await setMcpObservation(entry.name, agent, false)
      setEditing(entry)
      setAddOpen(true)
    } catch (error) {
      setObservationNotice({ tone: 'error', message: t('mcpLibrary.observationFailed', { error: String(error) }) })
    } finally {
      setConfigBusy(false)
      await loadMcpObservationStatuses().catch(() => {})
      await checkMcpStatuses().catch(() => {})
    }
  }

  async function toggleDshObservation(enabled: boolean) {
    setBusyDshObservation(true)
    setObservationNotice(null)
    try {
      if (!dshBridgeInstalled) {
        // 未安装时开启观测 = 一键接入整个桥接插件；关闭则是天然无操作。
        if (enabled) await setDshBridge(true)
      } else {
        const features = dshBridge?.features ?? { injection: true, observation: true, usage: true, collect: true, tools: true }
        await setDshBridgeFeatures({ ...features, observation: enabled })
      }
    } catch (error) {
      setObservationNotice({ tone: 'error', message: t('mcpLibrary.dshPluginFailed', { error: String(error) }) })
    } finally {
      setBusyDshObservation(false)
      await loadDshBridge().catch(() => {})
    }
  }

  async function handleDelete(entry: McpCatalogEntry) {
    const equipped = entry.assigned_agents.map(id => targetOf(id)?.label ?? id).join(', ')
    if (!(await confirm({
      title: t('mcpLibrary.deleteTitle'),
      message: t('mcpLibrary.deleteConfirm', { name: entry.name }),
      detailLines: [
        { label: t('mcpLibrary.fieldName'), value: entry.name },
        ...(equipped ? [{ label: t('mcpLibrary.deleteEquipped'), value: equipped }] : []),
      ],
      confirmLabel: t('mcpLibrary.delete'),
      tone: 'danger',
    }))) return
    setLoading(true)
    try {
      await deleteMcpEntry(entry.name)
      setNotice(t('mcpLibrary.deleteDone', { name: entry.name }))
    } catch (error) {
      setNotice(t('mcpLibrary.deleteFailed', { error: String(error) }))
    } finally {
      setLoading(false)
    }
  }

  if (booting) {
    return (
      <div className="flex h-full items-center justify-center gap-2 text-sm text-gray-500 dark:text-gray-400">
        <Loader2 size={16} className="animate-spin" />{t('mcpLibrary.booting')}
      </div>
    )
  }

  // Keep the same keyed child under the same root in both views so a catalog
  // failure/recovery cannot discard the selector's draft, errors or saved state.
  const configSelector = (
    <ClaudeDesktopConfigSelector
      key="claude-desktop-config"
      disabled={loading || operationOpen}
      onBusyChange={setConfigBusy}
      onChanged={refreshAfterConfigChange}
    />
  )

  const statusCard = (label: string, value: string | number, hint?: string, tone?: 'warn', hintTitle?: string) => (
    <div className="min-w-0 py-2 sm:px-4 sm:first:pl-0">
      <div className="flex items-baseline gap-2">
        <span className={`text-lg font-semibold tabular-nums ${tone === 'warn' ? 'text-amber-700 dark:text-amber-300' : 'text-gray-900 dark:text-gray-100'}`}>{value}</span>
        <span className="text-xs font-medium text-gray-600 dark:text-gray-300">{label}</span>
      </div>
      {hint && <p className="mt-0.5 break-words text-xs leading-5 text-gray-500 dark:text-gray-400" title={hintTitle ?? hint}>{hint}</p>}
    </div>
  )

  if (equipmentOpen) return <EquipmentProfiles onBack={() => { setEquipmentOpen(false); void refreshAll() }} />

  return (
    <div className="flex h-full min-h-0 flex-col">
      {/* header */}
      <div className="fluent-page-header fluent-command-header flex flex-wrap items-center gap-3 border-b border-gray-200 dark:border-gray-800">
        <div className="mr-auto flex min-w-0 items-center gap-4">
          <div className="min-w-0">
            <h1 className="flex items-center gap-2 font-semibold text-gray-900 dark:text-gray-100">
              <Plug size={18} className="text-violet-500" />{t('mcpLibrary.title')}
            </h1>
            <p className="truncate text-xs text-gray-500 dark:text-gray-400">{t('mcpLibrary.subtitle')}</p>
          </div>
        </div>
        <button
          onClick={() => { void refreshAll() }}
          disabled={loading || configBusy}
          className="inline-flex items-center gap-1 rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 transition hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-200 dark:hover:bg-gray-700"
        >
          <RefreshCw size={13} className={loading ? 'animate-spin' : ''} />{t('mcpLibrary.refreshStatus')}
        </button>
        {section === 'services' && <EquipmentProfilesButton onClick={() => setEquipmentOpen(true)} />}
        {section === 'services' && !loadError && <>
            <div className="relative">
              <Search size={14} className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-gray-500" />
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t('mcpLibrary.search')}
                className="w-56 rounded-lg border border-gray-300 bg-white py-1.5 pl-8 pr-3 text-sm text-gray-800 outline-none transition focus:border-violet-400 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100"
              />
            </div>
            <button
              onClick={() => setImportOpen(true)}
              disabled={loading || configBusy}
              className="inline-flex items-center gap-1 rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs font-medium text-gray-700 transition hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-200 dark:hover:bg-gray-700"
            >
              <Download size={13} />{t('mcpLibrary.importFromAgents')}
            </button>
            <button
              onClick={() => { setEditing(null); setAddOpen(true) }}
              disabled={loading || configBusy}
              className="inline-flex items-center gap-1 rounded-lg bg-violet-600 px-2.5 py-1.5 text-xs font-medium text-white transition hover:bg-violet-500 disabled:opacity-50"
            >
              <Plus size={13} />{t('mcpLibrary.add')}
            </button>
        </>}
      </div>

      {!loadError && <>
        <div className="grid grid-cols-1 divide-y divide-gray-200 border-b border-gray-200 px-[var(--app-page-gutter)] py-2 sm:grid-cols-3 sm:divide-x sm:divide-y-0 dark:divide-gray-800 dark:border-gray-800" aria-label={t('mcpLibrary.statusCards')}>
          {statusCard(t('mcpLibrary.servicesCount'), mcpCatalog.length,
            t('mcpLibrary.serviceLocations', { local: mcpCatalog.length - remoteServices, remote: remoteServices }))}
          {statusCard(t('mcpLibrary.dashboardCalls'),
            dashboardError ? t('mcpLibrary.statusUnavailable') : dashboardStats?.total_calls ?? '—',
            dashboardError ? t('mcpLibrary.dashboardRefreshFailed') : t('mcpLibrary.dashboardCallsHint'))}
          {statusCard(t('mcpLibrary.healthScore'),
            dashboardError ? t('mcpLibrary.statusUnavailable') : healthScore,
            dashboardError ? t('mcpLibrary.dashboardRefreshFailed') : !dashboardStats ? undefined
              : failureRate7d === null ? t('mcpLibrary.healthEmpty', { range: healthWindow })
                : t('mcpLibrary.healthSummary', { range: healthWindow, rate: `${(failureRate7d * 100).toFixed(1)}%`, count: confirmedCalls7d }),
            unhealthyTools.length > 0 ? 'warn' : undefined, healthWindowDetail)}
        </div>
        {unhealthyTools.length > 0 && <details className="group shrink-0 border-b border-gray-200 px-[var(--app-page-gutter)] text-xs dark:border-gray-800">
          <summary className="flex cursor-pointer list-none items-center gap-2 rounded py-2.5 text-amber-700 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-violet-500 dark:text-amber-300 [&::-webkit-details-marker]:hidden">
            <ChevronRight size={14} aria-hidden="true" className="shrink-0 transition-transform group-open:rotate-90 motion-reduce:transition-none" />
            <span className="min-w-0 flex-1 truncate font-medium" title={[t('mcpLibrary.unhealthyToolsTitle', { range: healthWindow, count: unhealthyTools.length }), healthWindowDetail].filter(Boolean).join(' · ')}>{t('mcpLibrary.unhealthyToolsTitle', { range: healthWindow, count: unhealthyTools.length })}</span>
            <span className="shrink-0 group-open:hidden">{t('mcpLibrary.expandDetails')}</span>
            <span className="hidden shrink-0 group-open:inline">{t('mcpLibrary.collapseDetails')}</span>
          </summary>
          <ul tabIndex={0} aria-label={t('mcpLibrary.unhealthyToolsTitle', { range: healthWindow, count: unhealthyTools.length })} className="mb-3 max-h-40 space-y-1.5 overflow-y-auto rounded focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500">
            {unhealthyTools.map(tool => {
              const confirmed = tool.successful_calls + tool.failed_calls
              const rate = `${(tool.failed_calls / confirmed * 100).toFixed(1)}%`
              return <li key={JSON.stringify([tool.server_name, tool.tool_name])} className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-0.5">
                <button type="button" disabled={!onSectionChange || !healthDatesValid} onClick={() => showToolFailures(tool.server_name, tool.tool_name, dashboardStats ? { start: dashboardStats.health_start_at, end: dashboardStats.health_end_at } : null)}
                  title={t('mcpLibrary.viewToolFailures')} className="min-w-0 rounded text-left text-violet-700 underline underline-offset-2 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 disabled:text-gray-500 disabled:no-underline dark:text-violet-300">{tool.server_name} / {tool.tool_name}</button>
                <span className="text-amber-700 dark:text-amber-300">{t('mcpLibrary.unhealthyToolRate', { rate, failed: tool.failed_calls, count: confirmed })}</span>
              </li>
            })}
          </ul>
        </details>}
      </>}
      <div hidden={!loadError && section !== 'services'}>{configSelector}</div>

      {loadError && <div role="alert" className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 overflow-y-auto p-6 text-center">
        <p className="text-sm font-medium text-red-600 dark:text-red-400">{t('mcpLibrary.loadFailed')}</p>
        <p className="max-w-xl break-words text-xs text-gray-500 dark:text-gray-400">{loadError}</p>
        <ErrorRecovery onRetry={() => { void refreshAll() }} disabled={loading || configBusy} />
      </div>}
      {!loadError && section === 'services' && mcpObservationError && (
        <div role="alert" className="border-b border-red-200 bg-red-50 px-[var(--app-page-gutter)] py-2 text-xs text-red-600 dark:border-red-800 dark:bg-red-500/10 dark:text-red-300">
          {t('mcpLibrary.observationLoadFailed', { error: mcpObservationError })}
        </div>
      )}
      {!loadError && section === 'services' && observationNotice && (
        <div role={observationNotice.tone === 'error' ? 'alert' : 'status'} className={`border-b px-[var(--app-page-gutter)] py-2 text-xs ${observationNotice.tone === 'error' ? 'border-red-200 bg-red-50 text-red-600 dark:border-red-800 dark:bg-red-500/10 dark:text-red-300' : observationNotice.tone === 'warning' ? 'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-800 dark:bg-amber-500/10 dark:text-amber-300' : 'border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-500/20 dark:bg-emerald-500/10 dark:text-emerald-300'}`}>
          {observationNotice.message}
        </div>
      )}
      {!loadError && statusError && (
        <div role="alert" className="border-b border-red-200 bg-red-50 px-[var(--app-page-gutter)] py-3 text-xs text-red-600 dark:border-red-800 dark:bg-red-500/10 dark:text-red-300">
          {t('mcpLibrary.statusFailed', { error: statusError })}
          <ErrorRecovery onRetry={() => { void refreshAll() }} disabled={loading || configBusy} />
        </div>
      )}
      {!loadError && section === 'services' && migrationNotices.length > 0 && (
        <div role="status" className="border-b border-amber-200 bg-amber-50 px-[var(--app-page-gutter)] py-3 text-xs leading-5 text-amber-800 dark:border-amber-800 dark:bg-amber-500/10 dark:text-amber-300">
          <p className="font-medium">{t('mcpLibrary.migrationNotice')}</p>
          {migrationNotices.map((message, index) => <p key={index} className="break-words">{message}</p>)}
        </div>
      )}
      {!loadError && notice && (
        <div className="flex items-center gap-2 border-b border-emerald-200 bg-emerald-50 px-[var(--app-page-gutter)] py-2 text-xs text-emerald-700 dark:border-emerald-500/20 dark:bg-emerald-500/10 dark:text-emerald-300">
          <Check size={12} className="shrink-0" />
          <span className="min-w-0 flex-1 break-all">{notice}</span>
          <button onClick={() => setNotice('')} className="shrink-0 text-emerald-500 transition hover:text-emerald-700 dark:hover:text-emerald-300" aria-label="dismiss"><X size={12} /></button>
        </div>
      )}

      {!loadError && section === 'services' && <>
      <div className="min-h-0 flex-1 overflow-y-auto px-[var(--app-page-gutter)] py-5">
        <MemoryMcpBridgeCards
          loading={loading}
          configBusy={configBusy}
          busyDshObservation={busyDshObservation}
          setBusyDshObservation={setBusyDshObservation}
          onObservationNotice={setObservationNotice}
          onNotice={setNotice}
          confirm={confirm}
          onOpenCloudSettings={onOpenCloudSettings}
        />
        {visible.length === 0 ? (
          <div className="mx-auto max-w-md py-16 text-center">
            <div className="mx-auto mb-3 flex h-14 w-14 items-center justify-center rounded-2xl bg-violet-100 dark:bg-violet-900/30">
              <Plug size={24} className="text-violet-600 dark:text-violet-400" />
            </div>
            <p className="text-sm font-medium text-gray-700 dark:text-gray-200">{t(mcpCatalog.length === 0 ? 'mcpLibrary.emptyTitle' : 'mcpLibrary.filteredEmptyTitle')}</p>
            <p className="mt-1 text-xs leading-5 text-gray-500 dark:text-gray-400">{t(mcpCatalog.length === 0 ? 'mcpLibrary.emptyHint' : 'mcpLibrary.filteredEmptyHint')}</p>
          </div>
        ) : (
          <div className="app-card-grid">
            {visible.map((entry) => {
              const isRemote = entry.transport === 'sse' || entry.transport === 'http'
              const configurationNeedsAttention = !mcpObservationError && mcpObservationStatuses.some(status => status.name === entry.name && ['configuration_required', 'configuration_error'].includes(status.state))
              const configurationStopPending = mcpObservationStatuses.some(status => status.name === entry.name && status.state === 'configuration_error')
              return (
                <article key={entry.name} className="rounded-xl border border-gray-200 bg-white p-4 transition hover:border-violet-300 dark:border-gray-700 dark:bg-gray-900 dark:hover:border-violet-500/40">
                  <div className="flex items-start gap-3">
                    <div className={`rounded-lg p-2 ${isRemote ? 'bg-sky-500/10 text-sky-600 dark:text-sky-400' : 'bg-violet-500/10 text-violet-600 dark:text-violet-400'}`}>
                      {isRemote ? <Globe size={16} /> : <Terminal size={16} />}
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <h3 className="min-w-0 truncate font-mono text-sm font-semibold text-gray-900 dark:text-gray-100">{entry.name}</h3>
                        <span className="shrink-0 rounded-full bg-gray-100 px-1.5 py-0.5 text-[11px] font-medium text-gray-600 dark:bg-gray-800 dark:text-gray-300">
                          {entry.transport === 'stdio' ? 'stdio' : entry.transport.toUpperCase()}
                        </span>
                      </div>
                      <p className="mt-0.5 truncate text-xs text-gray-500 dark:text-gray-400">{entry.description || t('mcpLibrary.noDescription')}</p>
                    </div>
                  </div>
                  {/* per-agent chips */}
                  <div className="mt-3 flex flex-wrap gap-1.5">
                    {TARGETS.map((target) => {
                      const assigned = entry.assigned_agents.includes(target.id)
                      const status = mcpStatusState === 'ready' ? statusOf(entry.name, target.id) : undefined
                      if (!assigned && !status) return null
                      const state = status?.state
                      const tone = state === 'installed'
                        ? 'border-emerald-500/50 bg-emerald-50 text-emerald-700 dark:border-emerald-500/30 dark:bg-emerald-500/10 dark:text-emerald-300'
                        : state === 'differs'
                          ? 'border-amber-500/50 bg-amber-50 text-amber-700 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-300'
                          : 'border-gray-300 bg-gray-50 text-gray-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-400'
                      const dot = state === 'installed' ? 'bg-emerald-500' : state === 'differs' ? 'bg-amber-500' : 'bg-gray-400'
                      return (
                        <span key={target.id} className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium ${tone}`}>
                          <span className={`h-1.5 w-1.5 rounded-full ${dot}`} />
                          {target.label}{!assigned && state !== 'unavailable' && ` · ${t('mcpLibrary.discoveredConfig')}`} · {t(state === 'installed' ? 'mcpLibrary.stateInstalled' : state === 'missing' ? 'mcpLibrary.stateMissing' : state === 'differs' ? 'mcpLibrary.stateDiffers' : 'mcpLibrary.statusUnavailable')}
                        </span>
                      )
                    })}
                    {entry.assigned_agents.length === 0 && (
                      <span className="text-[11px] text-gray-500 dark:text-gray-400">{t('mcpLibrary.notEquipped')}</span>
                    )}
                  </div>
                  {mcpStatusState === 'ready' && mcpStatuses.some(status => status.name === entry.name && (status.state === 'differs' || status.error)) && (
                    <details className="mt-3 text-xs text-gray-600 dark:text-gray-300">
                      <summary className="cursor-pointer rounded py-1 font-medium focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500">{t('mcpLibrary.configurationDetails')}</summary>
                      <p className="mt-1 leading-5">{t('mcpLibrary.configurationBaseline')}</p>
                      <ul className="mt-2 space-y-1">
                        {mcpStatuses.filter(status => status.name === entry.name && (status.state === 'differs' || status.error)).map(status => (
                          <li key={status.agent} className="break-words text-amber-800 dark:text-amber-300">
                            {targetOf(status.agent)?.label ?? status.agent} · {status.error ?? t('mcpLibrary.differingFields', { fields: status.differing_fields.map(field => t(`mcpLibrary.configFields.${field}`, { defaultValue: field })).join(' / ') })}
                          </li>
                        ))}
                      </ul>
                    </details>
                  )}
                  {entry.transport === 'stdio' && entry.assigned_agents.length > 0 && (
                    <div className="mt-3 rounded-lg border border-gray-100 px-3 py-2 dark:border-gray-800">
                      <div className="flex flex-wrap items-center gap-2 text-xs">
                        <Activity size={14} className="text-violet-600 dark:text-violet-400" />
                        <span className="font-medium text-gray-800 dark:text-gray-200">{t('mcpLibrary.observationCardTitle')}</span>
                        {TARGETS.filter(target => entry.assigned_agents.includes(target.id)).map(target => {
                          const observation = observationOf(entry.name, target.id)
                          const state = mcpObservationError ? undefined : observation?.state === 'observing' && observation.active_connections === 0 ? 'awaiting_connection' : observation?.state
                          const pluginObserved = target.id === 'dsh'
                          const pluginState = t(dshObservationEnabled ? 'mcpLibrary.dshPluginOn' : 'mcpLibrary.dshPluginOff')
                          return <span key={target.id} className={pluginObserved ? (dshObservationEnabled ? 'text-emerald-700 dark:text-emerald-300' : 'text-gray-500 dark:text-gray-400') : state === 'drifted' || state === 'recovery' || state === 'fallback' || state === 'configuration_required' || state === 'configuration_error' ? 'text-amber-700 dark:text-amber-300' : state === 'observing' ? 'text-emerald-700 dark:text-emerald-300' : 'text-gray-500 dark:text-gray-400'}>
                            {target.label} · {pluginObserved ? t('mcpLibrary.dshPluginInline', { state: pluginState }) : state ? t(`mcpLibrary.observationState.${state}`) : t('mcpLibrary.observationUnavailable')}
                            {!pluginObserved && (state === 'observing' || state === 'awaiting_connection' || state === 'fallback') && (observation?.pending_probe_connections ?? 0) > 0 && (
                              <span className="text-amber-700 dark:text-amber-300" title={t('mcpLibrary.probePendingTitle', { count: observation?.pending_probe_connections, version: observation?.probe_version ?? '' })}> · {t('mcpLibrary.probeUpdatedHint')}</span>
                            )}
                            {!pluginObserved && (state === 'observing' || state === 'awaiting_connection' || state === 'fallback') && observation?.probe_update_error && (
                              <span className="text-gray-500 dark:text-gray-400" title={observation.probe_update_error}> · {t('mcpLibrary.probeUpdateDeferred')}</span>
                            )}
                            {!pluginObserved && state === 'drifted' && <button type="button" disabled={busyObservation !== null || loading || configBusy || !!mcpObservationError} onClick={() => { void toggleObservation(entry.name, target.id, true) }} className="ml-1 rounded border border-amber-400 px-1.5 text-amber-800 disabled:opacity-50 dark:text-amber-300">{t('mcpLibrary.observationRetry')}</button>}
                            {!pluginObserved && state === 'fallback' && <button type="button" disabled={busyObservation !== null || loading || configBusy || !!mcpObservationError} onClick={() => { void repairObservation(entry.name, target.id) }} title={t('mcpLibrary.observationRepairHint')} className="ml-1 rounded border border-amber-400 px-1.5 text-amber-800 disabled:opacity-50 dark:text-amber-300">{t('mcpLibrary.observationRepair')}</button>}
                          </span>
                        })}
                        <button type="button" onClick={() => setExpandedObservations(current => current.includes(entry.name) ? current.filter(name => name !== entry.name) : [...current, entry.name])} aria-expanded={expandedObservations.includes(entry.name)} className="ml-auto text-violet-700 dark:text-violet-300">{t(expandedObservations.includes(entry.name) ? 'mcpLibrary.observationCollapse' : 'mcpLibrary.observationManage')}</button>
                      </div>
                      {expandedObservations.includes(entry.name) && <div className="mt-3 border-t border-gray-100 pt-2 dark:border-gray-800">
                        <div className="space-y-2">
                          {TARGETS.filter(target => entry.assigned_agents.includes(target.id)).map(target => {
                            const observation = mcpObservationError ? undefined : observationOf(entry.name, target.id)
                            const state = observation?.state === 'observing' && observation.active_connections === 0 ? 'awaiting_connection' : observation?.state
                            const enabled = state !== undefined && !['off', 'unsupported', 'configuration_required'].includes(state)
                            const busy = busyObservation === `${entry.name}:${target.id === 'codex_desktop' ? 'codex_cli' : target.id}`
                            if (target.id === 'dsh') {
                              return (
                                <div key={target.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
                                  <span className="min-w-24 text-gray-700 dark:text-gray-300">{target.label}</span>
                                  <span className={dshObservationEnabled ? 'text-emerald-700 dark:text-emerald-300' : 'text-gray-500 dark:text-gray-400'}>{t('mcpLibrary.dshPluginInline', { state: t(dshObservationEnabled ? 'mcpLibrary.dshPluginOn' : 'mcpLibrary.dshPluginOff') })}</span>
                                  <span className="text-gray-500 dark:text-gray-400">{t('mcpLibrary.dshPluginManaged')}</span>
                                  <button type="button" disabled={busyDshObservation || busyObservation !== null || loading || configBusy} onClick={() => { void toggleDshObservation(!dshObservationEnabled) }} className="rounded border border-violet-300 px-1.5 text-violet-700 disabled:opacity-50 dark:border-violet-500/40 dark:text-violet-300">{t(dshObservationEnabled ? 'mcpLibrary.dshPluginDisable' : 'mcpLibrary.dshPluginEnable')}</button>
                                  {busyDshObservation && <Loader2 size={12} className="animate-spin text-violet-500" />}
                                </div>
                              )
                            }
                            return (
                              <div key={target.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
                                <span className="min-w-24 text-gray-700 dark:text-gray-300">{target.label}</span>
                                <label className="inline-flex cursor-pointer items-center gap-2 text-gray-700 dark:text-gray-300">
                                  <input
                                    type="checkbox"
                                    checked={enabled}
                                    disabled={busyObservation !== null || loading || configBusy || !!mcpObservationError || state === undefined || state === 'unsupported'}
                                    onChange={event => { void toggleObservation(entry.name, target.id, event.target.checked) }}
                                    className="h-4 w-4 cursor-pointer accent-violet-600 disabled:cursor-not-allowed"
                                    aria-label={t('mcpLibrary.observationToggleFor', { agent: target.label })}
                                  />
                                  {t('mcpLibrary.observationToggle')}
                                </label>
                                <span className={state === 'observing' ? 'text-emerald-700 dark:text-emerald-300' : state === 'drifted' || state === 'recovery' || state === 'fallback' || state === 'configuration_required' || state === 'configuration_error' ? 'text-amber-700 dark:text-amber-300' : 'text-gray-500 dark:text-gray-400'}>
                                  {state ? t(`mcpLibrary.observationState.${state}`) : t('mcpLibrary.observationUnavailable')}
                                </span>
                                {observation && observation.active_connections > 0 && <span className="text-gray-500 dark:text-gray-400">{t('mcpLibrary.observationConnections', { count: observation.active_connections })}</span>}
                                {busy && <Loader2 size={12} className="animate-spin text-violet-500" />}
                              </div>
                            )
                          })}
                        </div>
                      </div>}
                    </div>
                  )}
                  {configurationNeedsAttention && <div role="status" className="mt-3 flex flex-wrap items-center gap-2 rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-900 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
                    <p className="min-w-0 flex-1 leading-5">{t(configurationStopPending ? 'mcpLibrary.argumentConfigurationPending' : 'mcpLibrary.argumentConfigurationRequired')}</p>
                    <button type="button" onClick={() => { void reconfigureAfterArgumentError(entry) }} disabled={loading || configBusy || busyObservation !== null}
                      className="shrink-0 rounded-md border border-amber-400 px-2.5 py-1.5 font-medium transition hover:bg-amber-100 focus-visible:outline focus-visible:outline-2 focus-visible:outline-amber-600 disabled:opacity-50 dark:border-amber-500/40 dark:hover:bg-amber-500/15">
                      {t('mcpLibrary.reconfigureArguments')}
                    </button>
                  </div>}
                  {/* actions */}
                  <div className="mt-3 flex items-center gap-1.5">
                    <button type="button" onClick={() => setExpandedAssignments(current => current.includes(entry.name) ? current.filter(name => name !== entry.name) : [...current, entry.name])}
                      aria-expanded={expandedAssignments.includes(entry.name)}
                      className="inline-flex items-center gap-1 rounded-md border border-gray-300 px-2 py-1 text-[11px] font-medium text-gray-700 transition hover:bg-gray-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-800">
                      {t('mcpLibrary.manageAgents')}
                    </button>
                    <button type="button" onClick={() => setArbitrating({ name: entry.name })} disabled={loading || configBusy} className="rounded-md border border-gray-300 px-2 py-1 text-[11px] font-medium text-gray-700 hover:bg-gray-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-800">{t('mcpLibrary.arbitration.open')}</button>
                    <button onClick={() => setEquipping(entry)} disabled={loading || configBusy} className="inline-flex items-center gap-1 rounded-md bg-violet-600 px-2 py-1 text-[11px] font-medium text-white transition hover:bg-violet-500 disabled:opacity-50">
                      <Plug size={11} />{t('mcpLibrary.equip')}
                    </button>
                    <button onClick={() => { setToolDiscoveryRequest(current => ({ service: entry.name, nonce: (current?.nonce ?? 0) + 1 })); onSectionChange?.('tools') }} disabled={loading || configBusy} className="inline-flex items-center gap-1 rounded-md border border-gray-300 px-2 py-1 text-[11px] font-medium text-gray-600 transition hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-300 dark:hover:bg-gray-800">
                      <Activity size={11} />{t('mcpLibrary.discoverTools')}
                    </button>
                    <button onClick={() => { if (configurationNeedsAttention) void reconfigureAfterArgumentError(entry); else { setEditing(entry); setAddOpen(true) } }} disabled={loading || configBusy} className="inline-flex items-center gap-1 rounded-md border border-gray-300 px-2 py-1 text-[11px] font-medium text-gray-600 transition hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-300 dark:hover:bg-gray-800">
                      <Pencil size={11} />{t('mcpLibrary.edit')}
                    </button>
                    <button onClick={() => { void handleDelete(entry) }} disabled={loading || configBusy} className="ml-auto inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium text-gray-500 transition hover:text-red-600 dark:hover:text-red-400 disabled:opacity-50">
                      <Trash2 size={11} />{t('mcpLibrary.delete')}
                    </button>
                  </div>
                  {expandedAssignments.includes(entry.name) && <div className="mt-3 divide-y divide-gray-100 rounded-lg border border-gray-200 dark:divide-gray-800 dark:border-gray-700">
                    {TARGETS.map(target => {
                      const assigned = entry.assigned_agents.includes(target.id)
                      const unsupported = isRemote && !target.remote
                      const state = mcpStatusState === 'ready' ? statusOf(entry.name, target.id)?.state : undefined
                      const needsRepair = assigned && (state === 'missing' || state === 'differs')
                      const busy = busyAssignment === `${entry.name}:${target.id}`
                      return <div key={target.id} className="flex flex-wrap items-center gap-2 px-3 py-2 text-xs">
                        <span className="min-w-28 font-medium text-gray-800 dark:text-gray-200">{target.label}</span>
                        <span className="text-gray-500 dark:text-gray-400">{unsupported ? t('mcpLibrary.remoteUnsupported') : state ? `${!assigned && state !== 'unavailable' ? `${t('mcpLibrary.discoveredConfig')} · ` : ''}${t(state === 'installed' ? 'mcpLibrary.stateInstalled' : state === 'differs' ? 'mcpLibrary.stateDiffers' : state === 'missing' ? 'mcpLibrary.stateMissing' : 'mcpLibrary.statusUnavailable')}` : assigned ? t('mcpLibrary.statusUnavailable') : t('mcpLibrary.notEquipped')}</span>
                        {needsRepair && <button type="button" onClick={() => { void changeAssignment(entry, target.id, true) }}
                          disabled={busyAssignment !== null || busyObservation !== null || loading || configBusy || !!mcpObservationError}
                          className="ml-auto rounded-md px-2.5 py-1.5 font-medium text-red-700 transition hover:bg-red-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-red-500 disabled:opacity-50 dark:text-red-300 dark:hover:bg-red-500/10">
                          {t('mcpLibrary.oneClickUninstall')}
                        </button>}
                        {!unsupported && <button type="button" onClick={() => { if (state === 'differs') setArbitrating({ name: entry.name, agent: target.id === 'codex_desktop' ? 'codex_cli' : target.id }); else void changeAssignment(entry, target.id, assigned, needsRepair) }}
                          disabled={busyAssignment !== null || busyObservation !== null || loading || configBusy || (assigned && !!mcpObservationError)}
                          className={`ml-auto rounded-md px-2.5 py-1.5 font-medium transition focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 disabled:opacity-50 ${assigned && !needsRepair ? 'text-red-700 hover:bg-red-50 dark:text-red-300 dark:hover:bg-red-500/10' : 'bg-violet-600 text-white hover:bg-violet-500'}`}>
                          {busy ? <Loader2 size={12} className="animate-spin" /> : t(state === 'differs' ? 'mcpLibrary.arbitration.open' : needsRepair ? 'mcpLibrary.oneClickRepair' : assigned ? 'mcpLibrary.oneClickUninstall' : 'mcpLibrary.oneClickConfigure')}
                        </button>}
                      </div>
                    })}
                  </div>}
                </article>
              )
            })}
          </div>
        )}
      </div>
      </>}

      {!loadError && section === 'tools' && <McpToolsSection catalog={mcpCatalog} discoverRequest={toolDiscoveryRequest} />}

      {!loadError && section === 'calls' && (
        <McpCallsSection
          active={active}
          catalog={mcpCatalog}
          refreshToken={callsRefreshToken}
          onDashboardRefresh={loadDashboard}
          onShowToolFailures={onSectionChange ? (server, tool) => showToolFailures(server, tool) : undefined}
        />
      )}

      {!loadError && section === 'errors' && (
        <McpErrorsSection active={active} catalog={mcpCatalog} scopeRequest={errorScopeRequest} />
      )}

      {addOpen && (
        <AddEditDialog
          initial={editing}
          editing={editing !== null}
          onClose={() => { setAddOpen(false); setEditing(null) }}
          onSaved={(name) => setNotice(t('mcpLibrary.saveDone', { name }))}
        />
      )}
      {equipping && (
        <EquipDialog entry={equipping} onClose={() => setEquipping(null)} onNotice={setNotice} />
      )}
      {arbitrating && <ConfigurationArbitrationDialog name={arbitrating.name} initialAgent={arbitrating.agent} onClose={() => setArbitrating(null)} onApplied={async result => {
        await refreshAll()
        setNotice(t(result.errors.length > 0 ? 'mcpLibrary.arbitration.partialToast' : 'mcpLibrary.arbitration.done', { count: result.applied_agents.length, name: result.entry.name }))
      }} />}
      {importOpen && (
        <ImportDialog onClose={() => { setImportOpen(false) }} onNotice={setNotice} onCompare={name => { setImportOpen(false); setArbitrating({ name }) }} />
      )}
      {confirmDialog}
    </div>
  )
})
