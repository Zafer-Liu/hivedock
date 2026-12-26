import { useCallback, useEffect, useRef, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { useTranslation } from 'react-i18next'
import { AlertCircle, Check, Copy, Loader2, Plug, RefreshCw, Settings2 } from 'lucide-react'
import {
  deriveCloudConnState,
  deriveCloudMcpState,
  useCloudVaultFields,
} from '../store/cloudVaultStore'
import { useVisiblePolling } from '../hooks/useVisiblePolling'
import { afterNextPaint } from '../lib/startupPerformance'
import {
  cloudKindLabelKey,
  cloudMcpStateStyle,
  cloudStateStyle,
  copyText,
} from '../lib/cloudVaultUi'

export function CloudVaultStatusPill({
  onOpenCloudSettings,
  onOpenMcpLibrary,
  active,
}: {
  onOpenCloudSettings: () => void
  onOpenMcpLibrary: () => void
  active: boolean
}) {
  const { t } = useTranslation()
  const {
    status,
    statusLoaded,
    probe,
    probing,
    syncing,
    lastSyncReport,
    lastSyncError,
    refreshStatus,
    runProbe,
    syncNow,
  } = useCloudVaultFields(
    'status',
    'statusLoaded',
    'probe',
    'probing',
    'syncing',
    'lastSyncReport',
    'lastSyncError',
    'refreshStatus',
    'runProbe',
    'syncNow',
  )
  const [open, setOpen] = useState(false)
  const [copiedEndpoint, setCopiedEndpoint] = useState(false)
  const containerRef = useRef<HTMLDivElement>(null)

  // Non-blocking initial load after first shell paint.
  useEffect(() => afterNextPaint(() => {
    void refreshStatus().then((next) => {
      if (next?.configured && next.enabled) void runProbe()
    })
  }), [refreshStatus, runProbe])

  const pollCloud = useCallback(async () => {
    const next = await refreshStatus()
    if (next?.configured && next.enabled) {
      await runProbe({ silent: true })
    }
  }, [refreshStatus, runProbe])

  useVisiblePolling(
    pollCloud,
    60_000,
    active && Boolean(status?.configured && status?.enabled && status.kind === 'server'),
  )

  useEffect(() => {
    const sub = listen('memory-vault-updated', () => {
      void refreshStatus()
    })
    return () => {
      void sub.then((unlisten) => unlisten())
    }
  }, [refreshStatus])

  useEffect(() => {
    if (!open) return
    const onPointerDown = (event: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(event.target as Node)) {
        setOpen(false)
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setOpen(false)
    }
    document.addEventListener('mousedown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('mousedown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [open])

  const vaultState = deriveCloudConnState(status, probe, probing, lastSyncError, lastSyncReport, statusLoaded)
  const mcpState = deriveCloudMcpState(status, probe, probing, statusLoaded)
  const vaultStyle = cloudStateStyle(vaultState)
  const mcpStyle = cloudMcpStateStyle(mcpState)

  const kind = status?.kind ?? probe?.kind
  const host = probe?.host ?? status?.host
  const latency = probe?.latency_ms
  const mcp = probe?.mcp
  const mcpEndpoint = mcp?.endpoint ?? (kind === 'server' && status?.base_url ? `${status.base_url}/mcp` : null)
  const configured = status?.configured ?? false
  const enabled = status?.enabled ?? false
  const busySync = syncing !== 'idle'
  const syncError = lastSyncError ?? lastSyncReport?.errors[0] ?? null

  const handleCopyEndpoint = async () => {
    if (!mcpEndpoint) return
    const ok = await copyText(mcpEndpoint)
    if (!ok) return
    setCopiedEndpoint(true)
    window.setTimeout(() => setCopiedEndpoint(false), 2000)
  }

  return (
    <div ref={containerRef} className="relative">
      <button
        type="button"
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={() => setOpen((value) => !value)}
        className="inline-flex h-7 items-center gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2.5 text-xs font-medium text-[var(--app-text)] transition hover:bg-[var(--app-hover)] focus-visible:outline-2 focus-visible:outline-[var(--app-focus)]"
        title={t('cloudVaultStatus.popoverTitle')}
      >
        <span className="inline-flex items-center gap-1.5">
          <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${vaultStyle.dot}`} aria-hidden="true" />
          <span className="hidden text-[var(--app-secondary)] sm:inline">{t('cloudVaultStatus.vaultPrefix')}</span>
          <span className={vaultStyle.text}>{t(`cloudVaultStatus.short.${vaultState}`)}</span>
          {status && status.conflicts > 0 && (
            <span className="rounded bg-amber-500/20 px-1 text-[10px] font-semibold tabular-nums text-amber-800 dark:text-amber-200">
              {status.conflicts}
            </span>
          )}
        </span>
        <span className="h-3.5 w-px bg-[var(--app-stroke)]" aria-hidden="true" />
        <span className="inline-flex items-center gap-1.5">
          <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${mcpStyle.dot}`} aria-hidden="true" />
          <span className="hidden text-[var(--app-secondary)] md:inline">{t('cloudVaultStatus.mcpPrefix')}</span>
          <span className={mcpStyle.text}>{t(`cloudVaultStatus.mcpShort.${mcpState}`)}</span>
          {mcpState === 'online' && mcp && mcp.tools.length > 0 && (
            <span className="hidden font-mono text-[10px] tabular-nums text-[var(--app-secondary)] lg:inline">
              {mcp.tools.length}
            </span>
          )}
        </span>
      </button>

      {open && (
        <div
          role="dialog"
          aria-label={t('cloudVaultStatus.popoverTitle')}
          className="absolute right-0 top-full z-40 mt-2 w-96 max-w-[calc(100vw-24px)] rounded-2xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4 text-xs text-[var(--app-text)] shadow-xl"
        >
          {/* Header */}
          <div className="flex items-center justify-between border-b border-[var(--app-stroke)] pb-2.5">
            <span className="text-xs font-semibold text-[var(--app-text)]">{t('cloudVaultStatus.popoverTitle')}</span>
            {probing && <Loader2 size={12} className="animate-spin text-[var(--app-secondary)] motion-reduce:animate-none" />}
          </div>

          {/* Block 1: Cloud Memory Vault */}
          <section className="mt-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3">
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-[var(--app-text)]">{t('cloudVaultStatus.vaultSectionTitle')}</span>
              <span className={`inline-flex items-center gap-1.5 rounded-lg border px-2 py-0.5 text-[11px] font-medium ${vaultStyle.pill}`}>
                <span className={`h-1.5 w-1.5 rounded-full ${vaultStyle.dot}`} aria-hidden="true" />
                {t(`cloudVaultStatus.label.${vaultState}`)}
              </span>
            </div>
            <dl className="mt-2 space-y-1 text-[var(--app-secondary)]">
              <div className="flex items-center justify-between gap-2">
                <dt>{t('cloudVaultStatus.target')}</dt>
                <dd className="font-medium text-[var(--app-text)]">{t(cloudKindLabelKey(kind))}</dd>
              </div>
              {host && (
                <div className="flex items-center justify-between gap-2">
                  <dt>{t('cloudVaultStatus.host')}</dt>
                  <dd className="truncate font-mono text-[11px] text-[var(--app-text)]" title={host}>{host}</dd>
                </div>
              )}
              {latency !== null && latency !== undefined && (
                <div className="flex items-center justify-between gap-2">
                  <dt>{t('cloudVaultStatus.latency')}</dt>
                  <dd className="font-mono tabular-nums text-[var(--app-text)]">
                    {t('memory.cloudCard.latencyMs', { ms: latency })}
                    {probe?.server_version ? ` · v${probe.server_version}` : ''}
                  </dd>
                </div>
              )}
              <div className="flex items-center justify-between gap-2">
                <dt>{t('cloudVaultStatus.lastSync')}</dt>
                <dd className="text-right text-[var(--app-text)]">
                  {status?.last_sync_at
                    ? new Date(status.last_sync_at).toLocaleString()
                    : t('cloudVaultStatus.neverSynced')}
                </dd>
              </div>
              {status && (status.dirty > 0 || status.conflicts > 0) && (
                <div className="pt-0.5 text-[11px] text-amber-700 dark:text-amber-300">
                  {t('cloudVaultStatus.pendingSummary', { dirty: status.dirty, conflicts: status.conflicts })}
                </div>
              )}
            </dl>
            {(probe?.error || syncError) && (
              <div role="alert" className="mt-2 flex items-start gap-1.5 rounded-lg border border-red-500/20 bg-red-500/10 p-2 text-[11px] text-red-700 dark:text-red-300">
                <AlertCircle size={12} className="mt-0.5 shrink-0" />
                <span className="min-w-0 break-all">{probe?.error ?? syncError}</span>
              </div>
            )}
          </section>

          {/* Block 2: Cloud MCP Server */}
          <section className="mt-2.5 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3">
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-[var(--app-text)]">{t('cloudVaultStatus.mcpSectionTitle')}</span>
              <span className={`inline-flex items-center gap-1.5 rounded-lg border px-2 py-0.5 text-[11px] font-medium ${mcpStyle.pill}`}>
                <span className={`h-1.5 w-1.5 rounded-full ${mcpStyle.dot}`} aria-hidden="true" />
                {t(`cloudVaultStatus.mcpShort.${mcpState}`)}
              </span>
            </div>
            <p className="mt-1 text-[11px] text-[var(--app-secondary)]">{t(`cloudVaultStatus.mcpLabel.${mcpState}`)}</p>

            {mcpEndpoint && (
              <div className="mt-2 flex items-center gap-1.5">
                <code className="min-w-0 flex-1 truncate rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] text-[var(--app-text)]" title={mcpEndpoint}>
                  {mcpEndpoint}
                </code>
                <button
                  type="button"
                  onClick={() => { void handleCopyEndpoint() }}
                  className="inline-flex shrink-0 items-center justify-center rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-1 text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                  title={t(copiedEndpoint ? 'common.copied' : 'common.copy')}
                  aria-label={t(copiedEndpoint ? 'common.copied' : 'common.copy')}
                >
                  {copiedEndpoint ? <Check size={12} className="text-emerald-600" /> : <Copy size={12} />}
                </button>
              </div>
            )}

            {(mcp?.protocol_version || (mcp?.latency_ms !== null && mcp?.latency_ms !== undefined) || (mcp && mcp.tools.length > 0) || mcp?.semantic_search_enabled === true || mcp?.oauth_enabled === true) && (
              <div className="mt-2 flex flex-wrap items-center gap-2 text-[11px] text-[var(--app-secondary)]">
                {mcp.protocol_version && (
                  <span className="rounded bg-[var(--app-surface)] px-1.5 py-0.5 font-mono text-[var(--app-text)]">
                    MCP {mcp.protocol_version}
                  </span>
                )}
                {mcp.latency_ms !== null && mcp.latency_ms !== undefined && (
                  <span className="rounded bg-[var(--app-surface)] px-1.5 py-0.5 font-mono tabular-nums text-[var(--app-text)]">
                    {t('memory.cloudCard.latencyMs', { ms: mcp.latency_ms })}
                  </span>
                )}
                {mcp.tools.length > 0 && (
                  <span className="font-medium text-[var(--app-text)]">
                    {t('cloudVaultStatus.toolsCount', { count: mcp.tools.length })}
                  </span>
                )}
                {mcp.semantic_search_enabled === true && (
                  <span className="rounded border border-[var(--app-stroke)] bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--app-accent)]">
                    {t('cloudVaultStatus.capSemantic')}
                  </span>
                )}
                {mcp.oauth_enabled === true && (
                  <span className="rounded border border-[var(--app-stroke)] bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--app-accent)]">
                    {t('cloudVaultStatus.capOAuth')}
                  </span>
                )}
              </div>
            )}

            {mcp && mcp.tools.length > 0 && (
              <div className="mt-2 flex flex-wrap gap-1">
                {mcp.tools.map((tool) => (
                  <code key={tool} className="rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-1.5 py-0.5 text-[10px] text-[var(--app-secondary)]">
                    {tool}
                  </code>
                ))}
              </div>
            )}

            {mcp?.error && mcpState !== 'zero_knowledge' && (
              <div role="alert" className="mt-2 flex items-start gap-1.5 rounded-lg border border-red-500/20 bg-red-500/10 p-2 text-[11px] text-red-700 dark:text-red-300">
                <AlertCircle size={12} className="mt-0.5 shrink-0" />
                <span className="min-w-0 break-all">{mcp.error}</span>
              </div>
            )}
          </section>

          {/* Footer actions */}
          <div className="mt-3 grid grid-cols-2 gap-2">
            <button
              type="button"
              disabled={!configured || !enabled || probing}
              onClick={() => { void runProbe({ force: true }) }}
              className="inline-flex items-center justify-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-45"
            >
              {probing ? <Loader2 size={12} className="animate-spin motion-reduce:animate-none" /> : <RefreshCw size={12} />}
              {t('cloudVaultStatus.checkNow')}
            </button>
            <button
              type="button"
              disabled={!configured || !enabled || busySync}
              onClick={() => { void syncNow().catch(() => {}) }}
              className="inline-flex items-center justify-center gap-1 rounded-lg bg-blue-600 px-2.5 py-1.5 font-medium text-white hover:bg-blue-700 disabled:opacity-45"
            >
              {busySync ? <Loader2 size={12} className="animate-spin motion-reduce:animate-none" /> : null}
              {t('memory.cloudCard.syncNow')}
            </button>
            <button
              type="button"
              onClick={() => {
                setOpen(false)
                onOpenMcpLibrary()
              }}
              className="inline-flex items-center justify-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
            >
              <Plug size={12} />
              {t('cloudVaultStatus.openMcpLibrary')}
            </button>
            <button
              type="button"
              onClick={() => {
                setOpen(false)
                onOpenCloudSettings()
              }}
              className="inline-flex items-center justify-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
            >
              <Settings2 size={12} />
              {t('cloudVaultStatus.openSettings')}
            </button>
          </div>
        </div>
      )}
    </div>
  )
}
