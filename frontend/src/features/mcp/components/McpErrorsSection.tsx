import { memo, useCallback, useEffect, useRef, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { useTranslation } from 'react-i18next'
import { RefreshCw } from 'lucide-react'
import { mcpApi } from '../../../api/mcp'
import type { McpCatalogEntry, McpFailedCallPage } from '../../../types/mcp'

export interface McpErrorScopeRequest {
  server: string
  tool: string
  window: { start: string; end: string } | null
  nonce: number
}

let lastConsumedScopeNonce = 0

export const McpErrorsSection = memo(function McpErrorsSection({
  active,
  catalog,
  scopeRequest,
}: {
  active: boolean
  catalog: McpCatalogEntry[]
  scopeRequest: McpErrorScopeRequest | null
}) {
  const { t, i18n } = useTranslation()
  const initialScope = scopeRequest && scopeRequest.nonce !== lastConsumedScopeNonce ? scopeRequest : null
  const [errorServer, setErrorServer] = useState(() => initialScope?.server ?? '')
  const [errorOrigin, setErrorOrigin] = useState('')
  const [errorTool, setErrorTool] = useState(() => initialScope?.tool ?? '')
  const [errorWindow, setErrorWindow] = useState<{ start: string; end: string } | null>(() => initialScope?.window ?? null)
  const failedScope = JSON.stringify([errorServer, errorOrigin, errorTool, errorWindow])
  const [failedPage, setFailedPage] = useState<{ scope: string; page: McpFailedCallPage; baselineTotal: number } | null>(null)
  const failedPageRef = useRef(failedPage)
  const failedCalls = failedPage?.scope === failedScope ? failedPage.page : null
  const [newFailedCalls, setNewFailedCalls] = useState(0)
  const [failedHasMore, setFailedHasMore] = useState(true)
  const failedProbeId = useRef(0)
  const [failedCallsError, setFailedCallsError] = useState('')
  const [failedCallsLoading, setFailedCallsLoading] = useState(false)
  const failedRequestId = useRef(0)

  useEffect(() => {
    if (!scopeRequest || scopeRequest.nonce === lastConsumedScopeNonce) return
    lastConsumedScopeNonce = scopeRequest.nonce
    queueMicrotask(() => {
      setErrorServer(scopeRequest.server)
      setErrorOrigin('')
      setErrorTool(scopeRequest.tool)
      setErrorWindow(scopeRequest.window)
    })
  }, [scopeRequest])

  const loadFailedCalls = useCallback(async (offset = 0) => {
    const requestId = ++failedRequestId.current
    ++failedProbeId.current
    setFailedCallsLoading(true)
    setFailedCallsError('')
    try {
      const previous = failedPageRef.current?.scope === failedScope ? failedPageRef.current.page : null
      const cursor = offset > 0 ? previous?.calls.at(-1) : undefined
      const page = await mcpApi.telemetryMcpFailedCalls({
        offset: cursor ? 0 : offset, limit: 25, server: errorServer || null, origin: errorOrigin || null,
        tool: errorTool || null, startAt: errorWindow?.start ?? null, endAt: errorWindow?.end ?? null,
        snapshotId: offset > 0 ? previous?.snapshot_id ?? null : null,
        beforeAt: cursor?.occurred_at ?? null, beforeId: cursor?.id ?? null,
      })
      if (requestId !== failedRequestId.current) return
      const next = {
        scope: failedScope,
        baselineTotal: offset > 0 && failedPageRef.current?.scope === failedScope ? failedPageRef.current.baselineTotal : page.total,
        page: offset > 0 && previous ? {
          ...page, calls: [...previous.calls, ...page.calls.filter(call => !previous.calls.some(old => old.id === call.id))],
        } : page,
      }
      failedPageRef.current = next
      setFailedPage(next)
      setFailedHasMore(page.calls.length === 25)
      if (offset === 0) setNewFailedCalls(0)
    } catch (error) {
      if (requestId === failedRequestId.current) setFailedCallsError(String(error))
    } finally {
      if (requestId === failedRequestId.current) setFailedCallsLoading(false)
    }
  }, [errorServer, errorOrigin, errorTool, errorWindow, failedScope])

  const checkNewFailures = useCallback(async () => {
    const previous = failedPageRef.current
    if (!previous || previous.scope !== failedScope) return
    const requestId = ++failedProbeId.current
    try {
      const latest = await mcpApi.telemetryMcpFailedCalls({
        offset: 0, limit: 1, server: errorServer || null, origin: errorOrigin || null,
        tool: errorTool || null, startAt: errorWindow?.start ?? null, endAt: errorWindow?.end ?? null,
        snapshotId: null,
      })
      if (requestId === failedProbeId.current && failedPageRef.current === previous) {
        setNewFailedCalls(Math.max(0, latest.total - previous.baselineTotal))
      }
    } catch {
      // Keep the user's loaded snapshot and expanded details while the next poll retries.
    }
  }, [errorServer, errorOrigin, errorTool, errorWindow, failedScope])

  const invalidateRequests = useCallback(() => {
    ++failedRequestId.current
    ++failedProbeId.current
  }, [])

  useEffect(() => {
    invalidateRequests()
    setNewFailedCalls(0)
    if (active) void loadFailedCalls()
    return invalidateRequests
  }, [active, loadFailedCalls, invalidateRequests])

  useEffect(() => {
    if (!active) return
    let disposed = false
    let polling = false
    let eventTimer: ReturnType<typeof setTimeout> | undefined
    const refreshLive = async () => {
      if (disposed || polling || document.visibilityState !== 'visible') return
      polling = true
      try {
        await checkNewFailures()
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
  }, [active, checkNewFailures])

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-[var(--app-page-gutter)] py-5">
      <div className="w-full">
        <div className="mb-4 flex flex-wrap items-start justify-between gap-3">
          <div>
            <h2 className="text-sm font-semibold text-gray-900 dark:text-gray-100">{t('mcpLibrary.errorLogTitle')}</h2>
          </div>
          <button type="button" onClick={() => { void loadFailedCalls() }} disabled={failedCallsLoading}
            className="inline-flex items-center gap-2 rounded-lg border border-gray-300 px-3 py-2 text-xs font-medium text-gray-700 hover:bg-gray-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-800">
            <RefreshCw size={14} className={failedCallsLoading ? 'animate-spin' : ''} />{t('mcpLibrary.refreshObservations')}
          </button>
        </div>
        {newFailedCalls > 0 && <button type="button" disabled={failedCallsLoading} onClick={() => { void loadFailedCalls() }} className="mb-3 rounded-lg bg-violet-50 px-3 py-2 text-sm text-violet-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:bg-violet-500/10 dark:text-violet-200">{t('mcpLibrary.newFailures', { count: newFailedCalls })}</button>}
        {(errorTool || errorWindow) && <div className="mb-3 flex flex-wrap items-center gap-2 text-xs text-gray-600 dark:text-gray-300">
          {errorTool && <span className="break-all">{errorServer} / {errorTool}</span>}
          {errorWindow && <span>{new Date(errorWindow.start).toLocaleString(i18n.language)} – {new Date(errorWindow.end).toLocaleString(i18n.language)}</span>}
          <button type="button" onClick={() => { setErrorTool(''); setErrorWindow(null) }} className="rounded px-2 py-1 text-violet-700 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:text-violet-300">{t('mcpLibrary.clearFailureScope')}</button>
        </div>}
        <div className="mb-4 flex flex-wrap gap-2">
          <select aria-label={t('mcpLibrary.callServerFilter')} value={errorServer} onChange={event => { setErrorServer(event.target.value); setErrorTool(''); setErrorWindow(null) }}
            className="min-w-44 rounded-lg border border-gray-300 bg-white px-3 py-2 text-xs text-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100">
            <option value="">{t('mcpLibrary.allServices')}</option>
            {errorServer && !catalog.some(entry => entry.name === errorServer) && <option value={errorServer}>{errorServer}</option>}
            {catalog.map(entry => <option key={entry.name} value={entry.name}>{entry.name}</option>)}
          </select>
          <select aria-label={t('mcpLibrary.callSourceFilter')} value={errorOrigin} onChange={event => setErrorOrigin(event.target.value)}
            className="min-w-44 rounded-lg border border-gray-300 bg-white px-3 py-2 text-xs text-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100">
            <option value="">{t('mcpLibrary.allSources')}</option>
            <option value="stdio_proxy">{t('mcpLibrary.observationSourceProxy')}</option>
            <option value="stdio_relay">{t('mcpLibrary.observationSourceRelay')}</option>
            <option value="transcript">{t('mcpLibrary.observationSourceTranscript')}</option>
            <option value="memory_mcp">{t('mcpLibrary.observationSourceMemoryMcp')}</option>
            <option value="dsh_plugin">{t('mcpLibrary.observationSourcePlugin')}</option>
          </select>
        </div>
        {failedCallsError && <p role="alert" className="app-reading-measure rounded-lg bg-red-50 px-4 py-3 text-xs text-red-700 dark:bg-red-500/10 dark:text-red-300">{t('mcpLibrary.failedCallsLoadFailed', { error: failedCallsError })}</p>}
        {failedCalls && <>
          <div className="mb-4 flex flex-wrap items-center gap-2 border-y border-gray-200 py-3 text-xs dark:border-gray-700">
            <span className="font-semibold text-gray-900 dark:text-gray-100">{t('mcpLibrary.failedTotal', { count: failedCalls.total })}</span>
            {failedCalls.categories.map(item => <span key={item.category} className="rounded-md bg-red-50 px-2 py-1 text-red-700 dark:bg-red-500/10 dark:text-red-300">{t(`mcpLibrary.failureCategory.${item.category}`, { defaultValue: t('mcpLibrary.failureCategory.unknown_error') })} · {item.count}</span>)}
          </div>
          {failedCalls.total === 0 && <p className="py-12 text-center text-sm text-gray-500 dark:text-gray-400">{t('mcpLibrary.noFailedCalls')}</p>}
          <div className="divide-y divide-gray-200 dark:divide-gray-800">{failedCalls.calls.map(call => <details key={call.id} className="group py-3">
            <summary className="flex cursor-pointer list-none flex-wrap items-center gap-x-4 gap-y-1 rounded-md px-2 py-1 text-xs hover:bg-gray-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:hover:bg-gray-800">
              <span className="min-w-0 flex-1 break-all font-mono font-medium text-gray-900 dark:text-gray-100">{call.origin === 'stdio_relay' ? t('mcpLibrary.relaySystemError') : `${call.server_name} / ${call.tool_name}`}</span>
              <span className="font-medium text-red-700 dark:text-red-300">{t(`mcpLibrary.failureCategory.${call.error_category ?? 'unknown_error'}`, { defaultValue: t('mcpLibrary.failureCategory.unknown_error') })}</span>
              <span className="text-gray-500 dark:text-gray-400">{new Date(call.occurred_at).toLocaleString()}</span>
            </summary>
            <dl className="mt-2 grid gap-x-6 gap-y-2 rounded-lg bg-gray-50 px-4 py-3 text-xs dark:bg-gray-800 sm:grid-cols-2">
              <div><dt className="text-gray-500 dark:text-gray-400">{t('mcpLibrary.logSource')}</dt><dd className="mt-0.5 text-gray-800 dark:text-gray-200">{t(call.origin === 'stdio_relay' ? 'mcpLibrary.observationSourceRelay' : call.origin === 'memory_mcp' ? 'mcpLibrary.observationSourceMemoryMcp' : call.origin === 'transcript' ? 'mcpLibrary.observationSourceTranscript' : call.origin === 'dsh_plugin' ? 'mcpLibrary.observationSourcePlugin' : 'mcpLibrary.observationSourceProxy')} · {call.source}</dd></div>
              <div><dt className="text-gray-500 dark:text-gray-400">{t('mcpLibrary.logClient')}</dt><dd className="mt-0.5 break-all font-mono text-gray-800 dark:text-gray-200">{call.session_id}</dd></div>
              <div><dt className="text-gray-500 dark:text-gray-400">{t('mcpLibrary.logPhase')}</dt><dd className="mt-0.5 text-gray-800 dark:text-gray-200">{call.error_phase ? t(`mcpLibrary.failurePhase.${call.error_phase}`) : '—'}</dd></div>
              <div><dt className="text-gray-500 dark:text-gray-400">{t('mcpLibrary.logKind')}</dt><dd className="mt-0.5 text-gray-800 dark:text-gray-200">{call.failure_kind ? t(`mcpLibrary.failureKind.${call.failure_kind}`) : '—'}</dd></div>
              <div><dt className="text-gray-500 dark:text-gray-400">{t('mcpLibrary.logCode')}</dt><dd className="mt-0.5 font-mono text-gray-800 dark:text-gray-200">{call.error_code ?? '—'}</dd></div>
              <div><dt className="text-gray-500 dark:text-gray-400">{t('mcpLibrary.logResult')}</dt><dd className="mt-0.5 text-gray-800 dark:text-gray-200">{t(call.result_observed ? 'mcpLibrary.failureResultObserved' : 'mcpLibrary.failureResultMissing')}</dd></div>
              {call.error_reason && <div className="sm:col-span-2"><dt className="text-gray-500 dark:text-gray-400">{t('mcpLibrary.logReason')}</dt><dd className="app-reading-measure mt-0.5 break-words text-gray-800 dark:text-gray-200">{call.error_reason}</dd></div>}
            </dl>
            <p className="app-reading-measure mt-2 px-2 text-xs leading-5 text-gray-600 dark:text-gray-300">{t(`mcpLibrary.failureAdvice.${call.failure_kind ?? call.error_category ?? 'unknown'}`, { defaultValue: t('mcpLibrary.failureAdvice.unknown') })}</p>
          </details>)}</div>
          {failedHasMore && failedCalls.calls.length < failedCalls.total && <button type="button" onClick={() => { void loadFailedCalls(failedCalls.calls.length) }} disabled={failedCallsLoading}
            className="mt-4 rounded-lg border border-gray-300 px-3 py-2 text-xs font-medium text-gray-700 hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-800">{t('mcpLibrary.moreFailedCalls', { count: failedCalls.total - failedCalls.calls.length })}</button>}
        </>}
        {failedCallsLoading && !failedCalls && <p className="py-8 text-center text-xs text-gray-500 dark:text-gray-400">{t('mcpLibrary.loadingFailedCalls')}</p>}
      </div>
    </div>
  )
})
