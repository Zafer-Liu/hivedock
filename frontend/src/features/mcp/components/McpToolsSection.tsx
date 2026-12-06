import { memo, useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Loader2, RefreshCw } from 'lucide-react'
import { mcpApi } from '../../../api/mcp'
import type { McpCatalogEntry, McpToolDiscovery } from '../../../types/mcp'

export interface McpToolDiscoveryRequest {
  service: string
  nonce: number
}

type DiscoveryState = { loading: boolean; error: string; result: McpToolDiscovery | null }

// Retain discovered tool schemas and active selection across tab switches without lifting state into McpLibrary.
const discoveryCache = new Map<string, DiscoveryState>()
let lastToolService = ''
let lastDiscoveryNonce = 0

export const McpToolsSection = memo(function McpToolsSection({
  catalog,
  discoverRequest = null,
}: {
  catalog: McpCatalogEntry[]
  discoverRequest?: McpToolDiscoveryRequest | null
}) {
  const { t } = useTranslation()
  const [toolService, setToolService] = useState(() =>
    discoverRequest && discoverRequest.nonce !== lastDiscoveryNonce ? discoverRequest.service : lastToolService,
  )
  const [toolDiscovery, setToolDiscovery] = useState<Record<string, DiscoveryState>>(() => Object.fromEntries(discoveryCache))

  const selectedEntry = catalog.find(entry => entry.name === toolService) ?? catalog[0]
  const selectedDiscovery = selectedEntry ? toolDiscovery[selectedEntry.name] : undefined

  const discoverTools = useCallback(async (entry: McpCatalogEntry) => {
    const start: DiscoveryState = { loading: true, error: '', result: discoveryCache.get(entry.name)?.result ?? null }
    discoveryCache.set(entry.name, start)
    setToolDiscovery(current => ({ ...current, [entry.name]: start }))
    try {
      const result = await mcpApi.mcpDiscoverTools({ name: entry.name })
      const done: DiscoveryState = { loading: false, error: '', result }
      discoveryCache.set(entry.name, done)
      setToolDiscovery(current => ({ ...current, [entry.name]: done }))
    } catch (error) {
      const failed: DiscoveryState = { loading: false, error: String(error), result: null }
      discoveryCache.set(entry.name, failed)
      setToolDiscovery(current => ({ ...current, [entry.name]: failed }))
    }
  }, [])

  useEffect(() => {
    if (!discoverRequest || discoverRequest.nonce === lastDiscoveryNonce) return
    lastDiscoveryNonce = discoverRequest.nonce
    lastToolService = discoverRequest.service
    const entry = catalog.find(item => item.name === discoverRequest.service)
    queueMicrotask(() => {
      setToolService(discoverRequest.service)
      if (entry && entry.transport !== 'sse' && entry.transport !== 'http') {
        void discoverTools(entry)
      }
    })
  }, [catalog, discoverRequest, discoverTools])

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-[var(--app-page-gutter)] py-5">
      <div className="w-full">
        <div className="mb-4 flex flex-wrap items-center gap-3">
          <div className="min-w-0 flex-1">
            <h2 className="text-sm font-semibold text-gray-900 dark:text-gray-100">{t('mcpLibrary.toolsTitle')}</h2>
          </div>
          <select aria-label={t('mcpLibrary.selectToolService')} value={selectedEntry?.name ?? ''}
            onChange={event => { lastToolService = event.target.value; setToolService(event.target.value) }}
            className="min-w-48 rounded-lg border border-gray-300 bg-white px-3 py-2 text-sm text-gray-800 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100">
            {catalog.map(entry => <option key={entry.name} value={entry.name}>{entry.name}</option>)}
          </select>
          <button type="button" onClick={() => { if (selectedEntry) void discoverTools(selectedEntry) }}
            disabled={!selectedEntry || selectedDiscovery?.loading || selectedEntry.transport === 'sse' || selectedEntry.transport === 'http'}
            className="inline-flex items-center gap-2 rounded-lg bg-violet-600 px-3 py-2 text-xs font-medium text-white hover:bg-violet-500 focus-visible:outline focus-visible:outline-2 focus-visible:outline-violet-500 disabled:opacity-50">
            {selectedDiscovery?.loading ? <Loader2 size={14} className="animate-spin" /> : <RefreshCw size={14} />}{t('mcpLibrary.discoverTools')}
          </button>
        </div>
        {selectedEntry && (selectedEntry.transport === 'sse' || selectedEntry.transport === 'http') && <p className="mb-3 text-sm text-gray-600 dark:text-gray-300">{t('mcpLibrary.toolsRemoteUnsupported')}</p>}
        {selectedDiscovery?.loading && <p role="status" className="mb-3 text-sm text-gray-600 dark:text-gray-300">{t('mcpLibrary.toolsLoading')}</p>}
        {!selectedEntry && <p className="py-12 text-center text-sm text-gray-500 dark:text-gray-400">{t('mcpLibrary.emptyTitle')}</p>}
        {selectedEntry && selectedEntry.transport !== 'sse' && selectedEntry.transport !== 'http' && !selectedDiscovery && <p className="border-t border-gray-200 py-10 text-center text-sm text-gray-500 dark:border-gray-700 dark:text-gray-400">{t('mcpLibrary.toolsStartHint')}</p>}
        {selectedDiscovery?.error && <p role="alert" className="app-reading-measure rounded-lg bg-red-50 px-4 py-3 text-sm text-red-700 dark:bg-red-500/10 dark:text-red-300">{t('mcpLibrary.toolsLoadFailed', { error: selectedDiscovery.error })}</p>}
        {selectedDiscovery?.result && <div className="border-t border-gray-200 dark:border-gray-700">
          <div className="flex flex-wrap items-center gap-3 py-3 text-xs text-gray-500 dark:text-gray-400">
            <span className="font-medium text-gray-800 dark:text-gray-200">{t(`mcpLibrary.toolsState.${selectedDiscovery.result.state}`)}</span>
            {['complete', 'empty', 'partial'].includes(selectedDiscovery.result.state) && <span>{t('mcpLibrary.toolCount', { count: selectedDiscovery.result.tools.length })}</span>}
            <span>{new Date(selectedDiscovery.result.fetched_at).toLocaleString()}</span>
          </div>
          {selectedDiscovery.result.reason && <p role={selectedDiscovery.result.state === 'error' ? 'alert' : undefined} className="app-reading-measure mb-3 text-xs text-amber-700 dark:text-amber-300">{selectedDiscovery.result.reason}</p>}
          {selectedDiscovery.result.state === 'partial' && <p role="status" className="mb-3 text-xs text-amber-700 dark:text-amber-300">{t('mcpLibrary.toolsPartialHint')}</p>}
          {selectedDiscovery.result.state === 'empty' && <p className="py-8 text-center text-sm text-gray-500 dark:text-gray-400">{t('mcpLibrary.toolsEmpty')}</p>}
          <div className="divide-y divide-gray-100 dark:divide-gray-800">{selectedDiscovery.result.tools.map(tool => <div key={tool.name} className="grid gap-1 py-3 sm:grid-cols-[minmax(12rem,1fr)_2fr] sm:gap-6">
            <span className="break-all font-mono text-xs font-medium text-gray-900 dark:text-gray-100">{tool.name}</span>
            <p className="app-reading-measure text-xs leading-5 text-gray-600 dark:text-gray-300">{tool.description || t('mcpLibrary.noDescription')}</p>
          </div>)}</div>
        </div>}
      </div>
    </div>
  )
})
