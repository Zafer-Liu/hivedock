import { useCallback, useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Check,
  ChevronDown,
  Cloud,
  Copy,
  GitMerge,
  Loader2,
  RefreshCw,
  Settings2,
  Smartphone,
  X,
} from 'lucide-react'
import { deriveCloudConnState, deriveCloudMcpState, useCloudVaultFields } from '../store/cloudVaultStore'
import {
  cloudKindLabelKey,
  cloudMcpStateStyle,
  cloudStateStyle,
  copyText,
  mobileEndpoints,
} from '../lib/cloudVaultUi'
import type { CloudConflict } from '../types/cloudVault'

export function CloudVaultCard({
  onSynced,
  onOpenSettings,
}: {
  onSynced?: () => void
  onOpenSettings?: () => void
}) {
  const { t } = useTranslation()
  const {
    status,
    probe,
    probing,
    syncing,
    lastSyncReport,
    lastSyncError,
    refreshStatus,
    runProbe,
    syncNow,
    pullNow,
  } = useCloudVaultFields(
    'status',
    'probe',
    'probing',
    'syncing',
    'lastSyncReport',
    'lastSyncError',
    'refreshStatus',
    'runProbe',
    'syncNow',
    'pullNow',
  )
  const [conflicts, setConflicts] = useState<CloudConflict[]>([])
  const [conflictsOpen, setConflictsOpen] = useState(false)
  const [selectedConflictKey, setSelectedConflictKey] = useState<string | null>(null)
  const [mergedContent, setMergedContent] = useState('')
  const [resolving, setResolving] = useState<string | null>(null)
  const [copiedKey, setCopiedKey] = useState<string | null>(null)

  const loadConflicts = useCallback(async () => {
    try {
      const entries = await invoke<CloudConflict[]>('cloud_vault_list_conflicts')
      setConflicts(entries)
      setSelectedConflictKey((current) => (
        entries.some((item) => item.object_key === current) ? current : entries[0]?.object_key ?? null
      ))
    } catch {
      setConflicts([])
    }
  }, [])

  useEffect(() => {
    void refreshStatus()
    void loadConflicts()
  }, [refreshStatus, loadConflicts])

  const handleSync = async () => {
    try {
      await syncNow()
      void loadConflicts()
    } catch {
      // Error surfaced via shared store state.
    } finally {
      // A push can fail after local rows were already imported.
      onSynced?.()
    }
  }

  const handlePull = async () => {
    try {
      await pullNow()
      void loadConflicts()
    } catch {
      // Error surfaced via shared store state.
    } finally {
      onSynced?.()
    }
  }

  const handleCopy = async (key: string, value: string) => {
    const ok = await copyText(value)
    if (!ok) return
    setCopiedKey(key)
    window.setTimeout(() => setCopiedKey((curr) => (curr === key ? null : curr)), 2000)
  }

  const configured = status?.configured ?? false
  const enabled = status?.enabled ?? false
  const busySync = syncing !== 'idle'
  const connState = deriveCloudConnState(status, probe, probing, lastSyncError, lastSyncReport)
  const mcpState = deriveCloudMcpState(status, probe, probing)
  const style = cloudStateStyle(connState)
  const mcpStyle = cloudMcpStateStyle(mcpState)
  const kind = status?.kind ?? probe?.kind ?? 'server'
  const host = probe?.host ?? status?.host
  const baseUrl = probe?.base_url ?? status?.base_url
  const effectiveMcpBaseUrl = kind === 'server'
    ? baseUrl
    : (status?.mcp_base_url ?? (probe?.mcp.endpoint ? probe.mcp.endpoint.replace(/\/mcp\/?$/i, '') : null))
  const hasMcp = kind === 'server' || Boolean(effectiveMcpBaseUrl)
  const mcp = probe?.mcp
  const endpoints = hasMcp && configured ? mobileEndpoints(effectiveMcpBaseUrl) : null
  const systemPrompt = t('memory.injection.cloudMcp.systemPromptText')
  const zeroKnowledge = hasMcp && mcpState === 'zero_knowledge'

  const selected = conflicts.find((item) => item.object_key === selectedConflictKey) ?? null
  const textFromPayload = (content: string | null) => {
    if (!content) return t('memory.cloudCard.deleted')
    if (selected?.object_kind !== 'l1') return content
    try { return (JSON.parse(content) as { content?: string }).content ?? content } catch { return content }
  }
  const localText = selected ? textFromPayload(selected.local_content) : ''
  const remoteText = selected ? textFromPayload(selected.remote_content) : ''

  useEffect(() => {
    if (selected) setMergedContent(selected.local_content ? localText : remoteText)
  // Reset only when switching conflict; localText is deliberately derived from it.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedConflictKey])

  const resolve = async (resolution: 'local' | 'remote' | 'merged') => {
    if (!selected) return
    setResolving(resolution)
    try {
      await invoke('cloud_vault_resolve_conflict', {
        objectKey: selected.object_key,
        resolution,
        mergedContent: resolution === 'merged' ? mergedContent : null,
      })
      await loadConflicts()
      await refreshStatus()
      onSynced?.()
    } finally {
      setResolving(null)
    }
  }

  return (
    <section className="order-15 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
      <div className="flex flex-wrap items-center gap-2">
        <div className="rounded-lg bg-[var(--app-accent-soft)] p-1.5 text-[var(--app-accent)]">
          <Cloud size={14} aria-hidden="true" />
        </div>
        <h2 className="text-sm font-semibold text-[var(--app-text)]">{t('memory.cloudCard.title')}</h2>
        <span
          className={`inline-flex items-center gap-1.5 rounded-lg border px-2 py-0.5 text-xs font-medium ${style.pill}`}
          title={t('memory.cloudCard.status')}
        >
          <span className={`h-1.5 w-1.5 rounded-full ${style.dot}`} aria-hidden="true" />
          {t(`cloudVaultStatus.short.${connState}`)}
        </span>
        {status?.dirty ? (
          <span className="rounded-lg border border-amber-500/25 bg-amber-500/10 px-1.5 py-0.5 text-xs text-amber-800 dark:text-amber-300">
            {t('memory.cloudCard.dirty', { count: status.dirty })}
          </span>
        ) : null}
        {(status?.conflicts ?? conflicts.length) > 0 ? (
          <button
            type="button"
            onClick={() => { setConflictsOpen(true); void loadConflicts() }}
            className="inline-flex items-center gap-1 rounded-lg border border-amber-500/30 bg-amber-500/15 px-2 py-0.5 text-xs font-medium text-amber-800 hover:bg-amber-500/25 dark:text-amber-200"
          >
            <AlertTriangle size={12} />
            {t('memory.cloudCard.conflicts', { count: status?.conflicts ?? conflicts.length })}
          </button>
        ) : null}
        <div className="ml-auto flex flex-wrap items-center gap-2">
          {configured && enabled && (
            <button
              type="button"
              onClick={() => { void runProbe({ force: true }) }}
              disabled={probing}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
            >
              {probing ? <Loader2 size={13} className="animate-spin motion-reduce:animate-none" /> : <RefreshCw size={13} />}
              {t('memory.cloudCard.recheck')}
            </button>
          )}
          <button
            type="button"
            onClick={() => { void handleSync() }}
            disabled={!configured || !enabled || busySync}
            className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-2.5 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
          >
            {syncing === 'syncing' ? <Loader2 size={13} className="animate-spin motion-reduce:animate-none" /> : <RefreshCw size={13} />}
            {syncing === 'syncing' ? t('memory.cloudCard.syncing') : t('memory.cloudCard.syncNow')}
          </button>
          <button
            type="button"
            onClick={() => { void handlePull() }}
            disabled={!configured || !enabled || busySync}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
          >
            {syncing === 'pulling' ? <Loader2 size={13} className="animate-spin motion-reduce:animate-none" /> : <Cloud size={13} />}
            {syncing === 'pulling' ? t('memory.cloudCard.pulling') : t('memory.cloudCard.pullNow')}
          </button>
        </div>
      </div>

      {!configured ? (
        <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--app-secondary)]">
          <p>{t('memory.cloudCard.notConfigured')}</p>
          {onOpenSettings && (
            <button
              type="button"
              onClick={onOpenSettings}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2.5 py-1 font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
            >
              <Settings2 size={12} />
              {t('memory.cloudCard.openSettings')}
            </button>
          )}
        </div>
      ) : !enabled ? (
        <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--app-secondary)]">
          <p>{t('memory.cloudCard.disabled')}</p>
          {onOpenSettings && (
            <button
              type="button"
              onClick={onOpenSettings}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2.5 py-1 font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
            >
              <Settings2 size={12} />
              {t('memory.cloudCard.openSettings')}
            </button>
          )}
        </div>
      ) : (
        <div className="mt-2.5 space-y-2 text-xs text-[var(--app-secondary)]">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="font-medium text-[var(--app-text)]">{t(cloudKindLabelKey(kind))}</span>
            {host && <span className="font-mono text-[11px]">{host}</span>}
            {probe?.latency_ms !== null && probe?.latency_ms !== undefined && (
              <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 font-mono text-[11px] tabular-nums text-[var(--app-text)]">
                {t('memory.cloudCard.latencyMs', { ms: probe.latency_ms })}
              </span>
            )}
            {probe?.server_version && (
              <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--app-secondary)]">
                v{probe.server_version}
              </span>
            )}
            {hasMcp && (
              <span className={`inline-flex items-center gap-1.5 rounded-lg border px-1.5 py-0.5 text-[11px] font-medium ${mcpStyle.pill}`}>
                <span className={`h-1.5 w-1.5 rounded-full ${mcpStyle.dot}`} aria-hidden="true" />
                {t('cloudVaultStatus.mcpPrefix')} · {t(`cloudVaultStatus.mcpShort.${mcpState}`)}
                {mcpState === 'online' && mcp && mcp.tools.length > 0 ? ` (${mcp.tools.length})` : ''}
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <span>
              {status && status.auto_interval_min > 0
                ? t('memory.cloudCard.autoOn', { min: status.auto_interval_min })
                : t('memory.cloudCard.autoOff')}
            </span>
            {status?.last_sync_at && (
              <span>
                {t('memory.cloudCard.lastSync', { time: new Date(status.last_sync_at).toLocaleString() })}
                {status.last_report ? ` · ${status.last_report}` : ''}
              </span>
            )}
          </div>

          {probe?.error && (connState === 'auth_error' || connState === 'offline' || connState === 'degraded') && (
            <div role="alert" className={`flex flex-wrap items-center gap-2 ${style.text}`}>
              <span className="break-all">{probe.error}</span>
              {connState === 'auth_error' && onOpenSettings && (
                <button
                  type="button"
                  onClick={onOpenSettings}
                  className="font-medium underline underline-offset-2 hover:opacity-80"
                >
                  {t('memory.cloudCard.openSettings')}
                </button>
              )}
            </div>
          )}
          {hasMcp && mcp?.error && (mcpState === 'auth_error' || mcpState === 'offline') && connState === 'online' && (
            <div role="alert" className={`flex flex-wrap items-center gap-2 ${mcpStyle.text}`}>
              <span className="break-all">{t('cloudVaultStatus.mcpPrefix')}: {mcp.error}</span>
              {onOpenSettings && (
                <button
                  type="button"
                  onClick={onOpenSettings}
                  className="font-medium underline underline-offset-2 hover:opacity-80"
                >
                  {t('memory.cloudCard.openSettings')}
                </button>
              )}
            </div>
          )}
          {lastSyncReport && lastSyncReport.errors.length > 0 && (
            <p role="alert" className="text-amber-700 dark:text-amber-300">{lastSyncReport.errors[0]}</p>
          )}
          {lastSyncError && (
            <p role="alert" className="text-red-600 dark:text-red-400">{lastSyncError}</p>
          )}

          {endpoints && (
            <details className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2">
              <summary className="flex cursor-pointer list-none items-center gap-1.5 font-medium text-[var(--app-text)]">
                <Smartphone size={13} className="text-[var(--app-accent)]" aria-hidden="true" />
                <span>{t('memory.cloudCard.mobileConnect')}</span>
                <ChevronDown size={13} className="ml-auto text-[var(--app-secondary)]" aria-hidden="true" />
              </summary>
              <div className="mt-2.5 space-y-2 border-t border-[var(--app-stroke)] pt-2.5">
                <EndpointCopyRow
                  label={t('memory.cloudCard.mcpEndpoint')}
                  value={endpoints.mcpUrl}
                  copied={copiedKey === 'mcp'}
                  onCopy={() => { void handleCopy('mcp', endpoints.mcpUrl) }}
                  copyLabel={t('common.copy')}
                  copiedLabel={t('common.copied')}
                />
                <EndpointCopyRow
                  label={t('memory.cloudCard.restEndpoint')}
                  value={endpoints.contextUrl}
                  copied={copiedKey === 'rest'}
                  onCopy={() => { void handleCopy('rest', endpoints.contextUrl) }}
                  copyLabel={t('common.copy')}
                  copiedLabel={t('common.copied')}
                />
                <div className="flex items-center justify-between gap-2 pt-0.5">
                  <span className="text-[11px] text-[var(--app-secondary)]">
                    {zeroKnowledge ? t('memory.cloudCard.mobileZeroKnowledgeHint') : t('memory.cloudCard.mobileAuthHint')}
                  </span>
                  <button
                    type="button"
                    onClick={() => { void handleCopy('prompt', systemPrompt) }}
                    className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                  >
                    {copiedKey === 'prompt' ? <Check size={11} className="text-emerald-600" /> : <Copy size={11} />}
                    {copiedKey === 'prompt' ? t('common.copied') : t('memory.cloudCard.systemPrompt')}
                  </button>
                </div>
              </div>
            </details>
          )}
        </div>
      )}

      {conflictsOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/45 p-4" role="dialog" aria-modal="true" aria-labelledby="cloud-conflict-title">
          <div className="flex max-h-[88vh] w-full max-w-5xl flex-col overflow-hidden rounded-2xl border border-[var(--app-stroke)] bg-[var(--app-surface)] shadow-2xl">
            <header className="flex items-start gap-3 border-b border-[var(--app-stroke)] bg-[var(--app-layer)] px-5 py-4">
              <div className="rounded-lg bg-amber-500/15 p-2 text-amber-700 dark:text-amber-300"><GitMerge size={18} /></div>
              <div className="min-w-0">
                <h3 id="cloud-conflict-title" className="text-sm font-semibold text-[var(--app-text)]">{t('memory.cloudCard.conflictTitle')}</h3>
                <p className="mt-0.5 text-xs text-[var(--app-secondary)]">{t('memory.cloudCard.conflictHint')}</p>
              </div>
              <button type="button" onClick={() => setConflictsOpen(false)} className="ml-auto rounded-lg p-1 text-[var(--app-secondary)] hover:bg-[var(--app-hover)]" aria-label={t('common.close')}><X size={17} /></button>
            </header>
            {selected ? (
              <div className="min-h-0 overflow-y-auto p-5">
                {conflicts.length > 1 && (
                  <select
                    aria-label={t('memory.cloudCard.conflictTitle')}
                    value={selected.object_key}
                    onChange={(event) => setSelectedConflictKey(event.target.value)}
                    className="mb-4 w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)]"
                  >
                    {conflicts.map((item) => <option key={item.object_key} value={item.object_key}>{item.object_key}</option>)}
                  </select>
                )}
                <div className="grid gap-3 md:grid-cols-2">
                  <ConflictPane title={t('memory.cloudCard.local')} value={localText} changedAt={selected.local_updated_at} />
                  <ConflictPane title={t('memory.cloudCard.remote')} value={remoteText} changedAt={selected.remote_updated_at} />
                </div>
                {selected.base_content && (
                  <details className="mt-3 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2 text-xs">
                    <summary className="cursor-pointer font-medium text-[var(--app-text)]">{t('memory.cloudCard.base')}</summary>
                    <pre className="mt-2 whitespace-pre-wrap break-words text-[var(--app-secondary)]">{textFromPayload(selected.base_content)}</pre>
                  </details>
                )}
                {selected.local_content && selected.remote_content && (
                  <div className="mt-4">
                    <label className="mb-1 block text-xs font-medium text-[var(--app-text)]">{t('memory.cloudCard.merge')}</label>
                    <textarea
                      value={mergedContent}
                      onChange={(event) => setMergedContent(event.target.value)}
                      rows={8}
                      className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-3 py-2 font-mono text-xs leading-5 text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
                    />
                  </div>
                )}
              </div>
            ) : (
              <div className="p-8 text-center text-sm text-[var(--app-secondary)]">{t('memory.cloudCard.noConflicts')}</div>
            )}
            {selected && (
              <footer className="flex flex-wrap justify-end gap-2 border-t border-[var(--app-stroke)] bg-[var(--app-layer)] px-5 py-3">
                <button type="button" onClick={() => { void resolve('remote') }} disabled={resolving !== null} className="rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50">
                  {resolving === 'remote' ? <Loader2 size={13} className="inline animate-spin motion-reduce:animate-none" /> : null} {t('memory.cloudCard.keepRemote')}
                </button>
                <button type="button" onClick={() => { void resolve('local') }} disabled={resolving !== null} className="rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-accent)] hover:bg-[var(--app-hover)] disabled:opacity-50">
                  {resolving === 'local' ? <Loader2 size={13} className="inline animate-spin motion-reduce:animate-none" /> : null} {t('memory.cloudCard.keepLocal')}
                </button>
                {selected.local_content && selected.remote_content && (
                  <button type="button" onClick={() => { void resolve('merged') }} disabled={resolving !== null || !mergedContent.trim()} className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50">
                    {resolving === 'merged' ? <Loader2 size={13} className="inline animate-spin motion-reduce:animate-none" /> : null} {t('memory.cloudCard.saveMerge')}
                  </button>
                )}
              </footer>
            )}
          </div>
        </div>
      )}
    </section>
  )
}

function EndpointCopyRow({
  label,
  value,
  copied,
  onCopy,
  copyLabel,
  copiedLabel,
}: {
  label: string
  value: string
  copied: boolean
  onCopy: () => void
  copyLabel: string
  copiedLabel: string
}) {
  return (
    <div className="flex flex-wrap items-center gap-2">
      <span className="min-w-32 text-[11px] font-medium text-[var(--app-secondary)]">{label}</span>
      <code className="min-w-0 flex-1 truncate rounded bg-[var(--app-surface)] px-2 py-1 text-[11px] text-[var(--app-text)] border border-[var(--app-stroke)]" title={value}>
        {value}
      </code>
      <button
        type="button"
        onClick={onCopy}
        className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
      >
        {copied ? <Check size={11} className="text-emerald-600" /> : <Copy size={11} />}
        {copied ? copiedLabel : copyLabel}
      </button>
    </div>
  )
}

function ConflictPane({ title, value, changedAt }: { title: string; value: string; changedAt: string | null }) {
  return (
    <article className="min-w-0 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-layer)]">
      <header className="flex items-center justify-between border-b border-[var(--app-stroke)] px-3 py-2 text-xs font-medium text-[var(--app-text)]">
        <span>{title}</span>
        {changedAt && <time className="font-normal text-[var(--app-secondary)]">{new Date(changedAt).toLocaleString()}</time>}
      </header>
      <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words p-3 text-xs leading-5 text-[var(--app-text)]">{value}</pre>
    </article>
  )
}
