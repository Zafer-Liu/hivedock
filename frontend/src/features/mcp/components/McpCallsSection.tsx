import { memo, useCallback, useEffect, useMemo, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { useTranslation } from 'react-i18next'
import { RefreshCw } from 'lucide-react'
import { useMcpFields } from '../../../store/mcpStore'
import type { McpCatalogEntry } from '../../../types/mcp'

export const McpCallsSection = memo(function McpCallsSection({
  active,
  catalog,
  refreshToken,
  onDashboardRefresh,
  onShowToolFailures,
}: {
  active: boolean
  catalog: McpCatalogEntry[]
  refreshToken: number
  onDashboardRefresh: () => Promise<void>
  onShowToolFailures?: (server: string, tool: string) => void
}) {
  const { t } = useTranslation()
  const { mcpCallStats, mcpCallRefreshState, mcpCallError, loadMcpCallStats } = useMcpFields(
    'mcpCallStats', 'mcpCallRefreshState', 'mcpCallError', 'loadMcpCallStats',
  )
  const [callServer, setCallServer] = useState('')
  const [callSource, setCallSource] = useState('')
  const [callClock, setCallClock] = useState(() => Date.now())
  const [callToolQuery, setCallToolQuery] = useState('')
  const [callToolSort, setCallToolSort] = useState<'calls' | 'failure' | 'name'>('calls')
  const [callToolPage, setCallToolPage] = useState(0)
  const [showCoverage, setShowCoverage] = useState(false)

  const reload = useCallback(async () => {
    setCallClock(Date.now())
    await loadMcpCallStats({ server: callServer || undefined, source: callSource || undefined, recentLimit: 200 })
  }, [loadMcpCallStats, callServer, callSource])

  const refreshAll = useCallback(async () => {
    await Promise.all([reload(), onDashboardRefresh()])
  }, [reload, onDashboardRefresh])

  useEffect(() => {
    if (!active) return
    void reload().catch(() => {})
  }, [active, reload, refreshToken])

  useEffect(() => {
    if (!active) return
    let disposed = false
    let polling = false
    let eventTimer: ReturnType<typeof setTimeout> | undefined
    const refreshLive = async () => {
      if (disposed || polling || document.visibilityState !== 'visible') return
      polling = true
      try {
        await reload().catch(() => {})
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
  }, [active, reload])

  const toolGroups = useMemo(() => {
    const keyword = callToolQuery.trim().toLocaleLowerCase()
    const groups = (mcpCallStats?.tools ?? []).filter(tool =>
      !keyword || `${tool.server_name ?? ''} ${tool.name}`.toLocaleLowerCase().includes(keyword))
    return groups.sort((a, b) => {
      if (callToolSort === 'name') return `${a.server_name ?? ''}/${a.name}`.localeCompare(`${b.server_name ?? ''}/${b.name}`)
      if (callToolSort === 'failure') {
        const difference = b.failed / (b.success + b.failed || 1) - a.failed / (a.success + a.failed || 1)
        if (difference !== 0) return difference
      }
      return b.calls - a.calls || `${a.server_name ?? ''}/${a.name}`.localeCompare(`${b.server_name ?? ''}/${b.name}`)
    })
  }, [mcpCallStats, callToolQuery, callToolSort])
  const toolPages = Math.max(1, Math.ceil(toolGroups.length / 25))
  const toolPage = Math.min(callToolPage, toolPages - 1)
  const visibleToolGroups = toolGroups.slice(toolPage * 25, (toolPage + 1) * 25)

  return (
    <div className="min-h-0 flex-1 overflow-y-auto space-y-4 px-[var(--app-page-gutter)] py-5">
      <section className="rounded-2xl border border-gray-200 bg-white p-4 dark:border-gray-700 dark:bg-gray-900">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div><h2 className="text-sm font-semibold text-gray-900 dark:text-gray-100">{t('mcpLibrary.observedCallsTitle')}</h2></div>
          <button onClick={() => { void refreshAll().catch(() => {}) }} disabled={mcpCallRefreshState === 'loading'} className="inline-flex items-center gap-1 rounded-lg border border-gray-300 px-2.5 py-1.5 text-xs text-gray-600 disabled:opacity-50 dark:border-gray-600 dark:text-gray-300"><RefreshCw size={12} className={mcpCallRefreshState === 'loading' ? 'animate-spin' : ''} />{t('mcpLibrary.refreshObservations')}</button>
        </div>
        <div className="mt-4 flex flex-wrap gap-2">
          <select aria-label={t('mcpLibrary.callServerFilter')} value={callServer} onChange={event => setCallServer(event.target.value)}
            className="min-w-44 rounded-lg border border-gray-300 bg-white px-3 py-2 text-xs text-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100">
            <option value="">{t('mcpLibrary.allServices')}</option>
            <option value="hivedock-memory">hivedock-memory · {t('mcpLibrary.observationSourceMemoryMcp')}</option>
            <option value="Vibe-Assistant-memory">Vibe-Assistant-memory · {t('mcpLibrary.observationSourceMemoryMcp')}</option>
            <option value="agent-manager-memory">agent-manager-memory · {t('mcpLibrary.observationSourceMemoryMcp')}</option>
            {catalog.map(entry => <option key={entry.name} value={entry.name}>{entry.name}</option>)}
          </select>
          <select aria-label={t('mcpLibrary.callSourceFilter')} value={callSource} onChange={event => setCallSource(event.target.value)}
            className="min-w-44 rounded-lg border border-gray-300 bg-white px-3 py-2 text-xs text-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100">
            <option value="">{t('mcpLibrary.allSources')}</option>
            <option value="stdio_proxy">{t('mcpLibrary.observationSourceProxy')}</option>
            <option value="claude">{t('mcpLibrary.observationSourceTranscript')}</option>
            <option value="memory_mcp">{t('mcpLibrary.observationSourceMemoryMcp')}</option>
            <option value="dsh">{t('mcpLibrary.observationSourcePlugin')}</option>
          </select>
        </div>
        {mcpCallError && <p role="alert" className="mt-3 text-xs text-red-600 dark:text-red-400">{t('mcpLibrary.observedLoadFailed', { error: mcpCallError })}</p>}
        {!mcpCallError && <div className="mt-3 grid grid-cols-2 gap-2 sm:grid-cols-4">
          {[[t('mcpLibrary.observedCalls'), mcpCallStats?.total_calls ?? '—'], [t('mcpLibrary.observedFailed'), mcpCallStats?.failed_calls ?? '—'], [t('mcpLibrary.observedPending'), mcpCallStats?.pending_calls ?? '—'], [t('mcpLibrary.observedUnknown'), mcpCallStats?.unknown_calls ?? '—']].map(([label, value]) => <div key={label} className="rounded-xl bg-gray-50 p-3 dark:bg-gray-800"><p className="text-[11px] text-gray-500 dark:text-gray-400">{label}</p><p className="mt-1 text-lg font-semibold text-gray-900 dark:text-gray-100">{value}</p></div>)}
        </div>}
        {!mcpCallError && <p className="mt-2 text-xs leading-5 text-gray-600 dark:text-gray-300">{t('mcpLibrary.pendingEvidenceHint')}</p>}
        {mcpCallStats && !mcpCallError && mcpCallStats.recent.length > 0 && <div className="mt-3">
          <p className="mb-1 text-xs font-medium text-gray-600 dark:text-gray-300">{t('mcpLibrary.recentCalls')}</p>
          <div className="max-h-72 space-y-1.5 overflow-y-auto">
            {mcpCallStats.recent.map(call => (
              <div key={`${call.source}-${call.id}`} className="flex flex-wrap items-center gap-x-2 gap-y-1 rounded-lg bg-gray-50 px-3 py-2 text-xs dark:bg-gray-800">
                <span className="font-mono">{call.server_name} / {call.tool_name}</span>
                <span className={call.status === 'success' ? 'text-emerald-600 dark:text-emerald-300' : call.status === 'failed' ? 'text-red-600 dark:text-red-400' : call.status === 'unknown' ? 'text-amber-800 dark:text-amber-300' : 'text-gray-500 dark:text-gray-400'}>
                  {t(call.status === 'success' ? 'mcpLibrary.observedSuccess' : call.status === 'failed' ? 'mcpLibrary.observedFailed' : call.status === 'unknown' ? 'mcpLibrary.observedUnknown' : 'mcpLibrary.observedPending')}
                </span>
                <span className="ml-auto text-gray-500 dark:text-gray-400">{t(call.origin === 'stdio_relay' ? 'mcpLibrary.observationSourceRelay' : call.origin === 'memory_mcp' ? 'mcpLibrary.observationSourceMemoryMcp' : call.origin === 'transcript' ? 'mcpLibrary.observationSourceTranscript' : call.origin === 'dsh_plugin' ? 'mcpLibrary.observationSourcePlugin' : 'mcpLibrary.observationSourceProxy')} · {new Date(call.occurred_at).toLocaleString()}</span>
                {call.status === 'unknown' && <p className="basis-full break-words text-xs leading-5 text-amber-800 dark:text-amber-300">{t(`mcpLibrary.observationUnknownReason.${call.error_reason ?? 'unknown'}`, { defaultValue: t('mcpLibrary.observationUnknownReason.unknown') })}</p>}
                {call.status === 'pending' && Number.isFinite(Date.parse(call.occurred_at)) && <p className="basis-full text-xs leading-5 text-gray-600 dark:text-gray-300">{t(callClock - Date.parse(call.occurred_at) < 60000 ? 'mcpLibrary.waitingLessThanMinute' : 'mcpLibrary.waitingMinutes', { count: Math.max(0, Math.floor((callClock - Date.parse(call.occurred_at)) / 60000)) })}</p>}
              </div>
            ))}
          </div>
        </div>}
        {mcpCallStats && !mcpCallError && mcpCallStats.recent.length === 0 && <p className="py-8 text-center text-xs text-gray-500 dark:text-gray-400">{t('mcpLibrary.noCallsForFilter')}</p>}
        {mcpCallStats && !mcpCallError && mcpCallStats.tools.length > 0 && <div className="mt-4 border-t border-gray-100 pt-3 dark:border-gray-800">
          <h3 className="mb-2 text-xs font-medium text-gray-700 dark:text-gray-300">{t('mcpLibrary.callByTool')}</h3>
          <div className="mb-2 flex flex-wrap gap-2">
            <input value={callToolQuery} onChange={event => { setCallToolQuery(event.target.value); setCallToolPage(0) }}
              aria-label={t('mcpLibrary.toolStatsSearch')} placeholder={t('mcpLibrary.toolStatsSearch')}
              className="min-w-0 flex-1 rounded-lg border border-gray-300 bg-white px-3 py-2 text-xs text-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100" />
            <select value={callToolSort} onChange={event => { setCallToolSort(event.target.value as typeof callToolSort); setCallToolPage(0) }} aria-label={t('mcpLibrary.toolStatsSort')}
              className="rounded-lg border border-gray-300 bg-white px-3 py-2 text-xs text-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100">
              <option value="calls">{t('mcpLibrary.toolSortCalls')}</option>
              <option value="failure">{t('mcpLibrary.toolSortFailure')}</option>
              <option value="name">{t('mcpLibrary.toolSortName')}</option>
            </select>
          </div>
          {toolGroups.length === 0 && <p className="py-3 text-xs text-gray-500 dark:text-gray-400">{t('mcpLibrary.noMatchingTools')}</p>}
          <div className="divide-y divide-gray-100 text-xs dark:divide-gray-800">{visibleToolGroups.map(tool => <div key={JSON.stringify([tool.server_name, tool.name])} className="flex flex-wrap items-center gap-3 py-2">
            <span className="min-w-0 flex-1 break-all font-mono text-gray-800 dark:text-gray-200">{tool.server_name} / {tool.name}</span>
            <span className="tabular-nums text-gray-600 dark:text-gray-300">{t('mcpLibrary.callToolSummary', { total: tool.calls, failed: tool.failed, pending: tool.pending, unknown: tool.unknown ?? 0 })}</span>
            {tool.failed > 0 && onShowToolFailures && <button type="button" onClick={() => onShowToolFailures(tool.server_name ?? '', tool.name)} className="rounded px-2 py-1 text-violet-700 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:text-violet-300">{t('mcpLibrary.viewToolFailures')}</button>}
          </div>)}</div>
          {toolGroups.length > 25 && <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-xs text-gray-600 dark:text-gray-300">
            <span>{t('mcpLibrary.toolStatsPage', { page: toolPage + 1, pages: toolPages, count: toolGroups.length })}</span>
            <div className="flex gap-2">
              <button type="button" disabled={toolPage === 0} onClick={() => setCallToolPage(toolPage - 1)} className="rounded border border-gray-300 px-3 py-1.5 disabled:opacity-50 dark:border-gray-600">{t('mcpLibrary.previousPage')}</button>
              <button type="button" disabled={toolPage + 1 >= toolPages} onClick={() => setCallToolPage(toolPage + 1)} className="rounded border border-gray-300 px-3 py-1.5 disabled:opacity-50 dark:border-gray-600">{t('mcpLibrary.nextPage')}</button>
            </div>
          </div>}
        </div>}
        {mcpCallStats && !mcpCallError && <div className="mt-3">
          <button type="button" onClick={() => setShowCoverage(current => !current)} aria-expanded={showCoverage} className="text-xs text-violet-700 hover:underline dark:text-violet-300">{t('mcpLibrary.coverageDetails')}</button>
          {showCoverage && <div className="mt-2 space-y-2 text-xs text-gray-500 dark:text-gray-400">
            <p>{t('mcpLibrary.observationSourceCounts', { native: mcpCallStats.native_calls, proxy: mcpCallStats.proxy_calls, transcript: mcpCallStats.transcript_calls, plugin: mcpCallStats.plugin_calls })}</p>
            <div className="flex flex-wrap gap-1.5">{mcpCallStats.coverage.map(item => <span key={item.source} title={item.state === 'unsupported' ? t('mcpLibrary.coverageReason.unsupported') : item.reason ?? undefined} className="rounded-full bg-violet-50 px-2 py-1 text-[11px] text-violet-700 dark:bg-violet-500/10 dark:text-violet-300">{item.source}: {t(`mcpLibrary.coverageState.${item.state}`, { defaultValue: item.state })}</span>)}</div>
          </div>}
        </div>}
      </section>
    </div>
  )
})
