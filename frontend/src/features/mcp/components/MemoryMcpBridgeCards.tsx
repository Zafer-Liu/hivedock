import { memo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Activity, Check, Cloud, Copy, Loader2, RefreshCw, Settings2, Terminal } from 'lucide-react'
import { TARGETS } from '../targets'
import { useMcpFields } from '../../../store/mcpStore'
import { deriveCloudMcpState, useCloudVaultFields } from '../../../store/cloudVaultStore'
import { cloudKindLabelKey, cloudMcpStateStyle, copyText } from '../../../lib/cloudVaultUi'
import type { ConfirmOptions } from '../../../components/ConfirmDialog'
import type { MemoryMcpTarget } from '../../../types/mcp'

export const MemoryMcpBridgeCards = memo(function MemoryMcpBridgeCards({
  loading,
  configBusy,
  busyDshObservation,
  setBusyDshObservation,
  onObservationNotice,
  onNotice,
  confirm,
  onOpenCloudSettings,
}: {
  loading: boolean
  configBusy: boolean
  busyDshObservation: boolean
  setBusyDshObservation: (busy: boolean) => void
  onObservationNotice: (notice: { message: string; tone: 'success' | 'warning' | 'error' } | null) => void
  onNotice: (message: string) => void
  confirm: (options: ConfirmOptions) => Promise<boolean>
  onOpenCloudSettings?: () => void
}) {
  const { t } = useTranslation()
  const {
    status: cloudStatus,
    probe: cloudProbe,
    probing: cloudProbing,
    runProbe: runCloudProbe,
  } = useCloudVaultFields('status', 'probe', 'probing', 'runProbe')
  const {
    memoryMcp,
    memoryMcpRuntime,
    memoryMcpRuntimeError,
    dshBridge,
    dshBridgeError,
    loadDshBridge,
    setDshBridge,
    setDshBridgeFeatures,
    checkMemoryMcp,
    checkMemoryMcpRuntime,
    installMemoryMcp,
    uninstallMemoryMcp,
  } = useMcpFields(
    'memoryMcp',
    'memoryMcpRuntime',
    'memoryMcpRuntimeError',
    'dshBridge',
    'dshBridgeError',
    'loadDshBridge',
    'setDshBridge',
    'setDshBridgeFeatures',
    'checkMemoryMcp',
    'checkMemoryMcpRuntime',
    'installMemoryMcp',
    'uninstallMemoryMcp',
  )

  const [expanded, setExpanded] = useState(false)
  const [memoryMcpAction, setMemoryMcpAction] = useState<MemoryMcpTarget | null>(null)
  const [memoryMcpActionError, setMemoryMcpActionError] = useState('')
  const [copiedCloudKey, setCopiedCloudKey] = useState<string | null>(null)
  const [now] = useState(() => Date.now())

  const cloudMcpState = deriveCloudMcpState(cloudStatus, cloudProbe, cloudProbing)
  const cloudMcpStyle = cloudMcpStateStyle(cloudMcpState)
  const cloudKind = cloudStatus?.kind ?? cloudProbe?.kind ?? 'server'
  const cloudEndpoint = cloudProbe?.mcp?.endpoint ?? (cloudKind === 'server' && cloudStatus?.base_url ? `${cloudStatus.base_url}/mcp` : null)
  const cloudMcp = cloudProbe?.mcp
  const cloudPrompt = t('memory.injection.cloudMcp.systemPromptText')

  async function handleCloudCopy(key: string, value: string) {
    const ok = await copyText(value)
    if (!ok) return
    setCopiedCloudKey(key)
    window.setTimeout(() => setCopiedCloudKey((curr) => (curr === key ? null : curr)), 2000)
  }

  const dshBridgeInstalled = dshBridge?.installed ?? false

  async function toggleDshBridgeInstalled(enabled: boolean) {
    setBusyDshObservation(true)
    onObservationNotice(null)
    try {
      await setDshBridge(enabled)
    } catch (error) {
      onObservationNotice({ tone: 'error', message: t('mcpLibrary.dshPluginFailed', { error: String(error) }) })
    } finally {
      setBusyDshObservation(false)
      await loadDshBridge().catch(() => {})
    }
  }

  async function renameDshBridge() {
    if (!(await confirm({
      title: t('mcpLibrary.dshBridgeRename'),
      message: t('mcpLibrary.dshBridgeRenameConfirm'),
      confirmLabel: t('mcpLibrary.dshBridgeRename'),
    }))) return
    await toggleDshBridgeInstalled(true)
  }

  async function toggleDshBridgeFeature(feature: 'injection' | 'observation' | 'usage' | 'collect' | 'tools', enabled: boolean) {
    if (!dshBridgeInstalled) return
    setBusyDshObservation(true)
    onObservationNotice(null)
    try {
      const features = dshBridge?.features ?? { injection: true, observation: true, usage: true, collect: true, tools: true }
      await setDshBridgeFeatures({ ...features, [feature]: enabled })
    } catch (error) {
      onObservationNotice({ tone: 'error', message: t('mcpLibrary.dshPluginFailed', { error: String(error) }) })
    } finally {
      setBusyDshObservation(false)
      await loadDshBridge().catch(() => {})
    }
  }

  return (
    <>
      {/* DeepSeek Harness 统一桥接插件：注入/观测/用量/收集/原生工具 */}
      <article className="mb-3 rounded-xl border border-gray-200 bg-white p-4 transition hover:border-violet-300 dark:border-gray-700 dark:bg-gray-900 dark:hover:border-violet-500/40">
        <div className="flex flex-wrap items-start gap-3">
          <div className="rounded-lg bg-violet-500/10 p-2 text-violet-600 dark:text-violet-400">
            <Activity size={16} />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <h3 className="min-w-0 truncate text-sm font-semibold text-gray-900 dark:text-gray-100">{t('mcpLibrary.dshPluginTitle')}</h3>
              <span className={`inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium ${dshBridgeInstalled ? 'border-emerald-500/50 bg-emerald-50 text-emerald-700 dark:border-emerald-500/30 dark:bg-emerald-500/10 dark:text-emerald-300' : 'border-gray-300 bg-gray-50 text-gray-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-400'}`}
                title={dshBridge?.detail ?? ''}>
                <span className={`h-1.5 w-1.5 rounded-full ${dshBridgeInstalled ? 'bg-emerald-500' : 'bg-gray-400'}`} />
                {dshBridgeInstalled ? t('mcpLibrary.dshBridgeVersion', { version: dshBridge?.version ?? '?' }) : t('mcpLibrary.dshBridgeMissing')}
              </span>
            </div>
            <p className="mt-1 text-xs leading-5 text-gray-500 dark:text-gray-400">{t('mcpLibrary.dshPluginHint')}</p>
            {dshBridgeInstalled && (dshBridge?.legacy_memory_inject || dshBridge?.legacy_mcp_observe) && (
              <p className="mt-1 break-words text-xs text-amber-600 dark:text-amber-400">{t('mcpLibrary.dshBridgeLegacy')}</p>
            )}
            {dshBridgeError && <p role="alert" className="mt-1 break-words text-xs text-red-600 dark:text-red-400">{t('mcpLibrary.dshPluginFailed', { error: dshBridgeError })}</p>}
          </div>
          {dshBridge?.rename_available && (
            <button type="button" onClick={() => { void renameDshBridge() }} disabled={busyDshObservation || loading || configBusy}
              className="shrink-0 rounded-md border border-violet-300 px-2.5 py-1.5 text-xs font-medium text-violet-700 transition hover:bg-violet-50 disabled:opacity-50 dark:border-violet-700 dark:text-violet-300 dark:hover:bg-violet-950">
              {t('mcpLibrary.dshBridgeRename')}
            </button>
          )}
          <button type="button" onClick={() => { void toggleDshBridgeInstalled(!dshBridgeInstalled) }} disabled={busyDshObservation || loading || configBusy}
            className="shrink-0 rounded-md border border-gray-300 px-2.5 py-1.5 text-xs font-medium text-gray-700 transition hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-800">
            {busyDshObservation ? <Loader2 size={12} className="animate-spin" /> : t(dshBridgeInstalled ? 'mcpLibrary.dshBridgeRemove' : 'mcpLibrary.dshBridgeInstall')}
          </button>
        </div>
        {dshBridgeInstalled && (
          <div className="mt-3 flex flex-wrap items-center gap-x-4 gap-y-2 border-t border-gray-100 pt-3 dark:border-gray-800">
            <span className="text-[11px] font-medium text-gray-500 dark:text-gray-400">{t('mcpLibrary.dshBridgeFeatures')}</span>
            {([['injection', 'dshBridgeFeatureInjection'], ['observation', 'dshBridgeFeatureObservation'], ['usage', 'dshBridgeFeatureUsage'], ['collect', 'dshBridgeFeatureCollect'], ['tools', 'dshBridgeFeatureTools']] as const).map(([feature, key]) => {
              const enabled = dshBridge?.features[feature] ?? true
              return (
                <label key={feature} className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-gray-700 dark:text-gray-300">
                  <input
                    type="checkbox"
                    checked={enabled}
                    disabled={busyDshObservation || loading || configBusy}
                    onChange={(event) => { void toggleDshBridgeFeature(feature, event.target.checked) }}
                    className="h-3.5 w-3.5 accent-violet-600"
                  />
                  {t(`mcpLibrary.${key}`)}
                </label>
              )
            })}
          </div>
        )}
      </article>

      {/* 内置共享记忆 MCP：与其他服务相同的条目展示 */}
      <article className="mb-3 rounded-xl border border-gray-200 bg-white p-4 transition hover:border-violet-300 dark:border-gray-700 dark:bg-gray-900 dark:hover:border-violet-500/40">
        <div className="flex items-start gap-3">
          <div className="rounded-lg bg-indigo-500/10 p-2 text-indigo-600 dark:text-indigo-400">
            <Terminal size={16} />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <h3 className="min-w-0 truncate font-mono text-sm font-semibold text-gray-900 dark:text-gray-100">hivedock-memory</h3>
              <span className="shrink-0 rounded-full bg-indigo-500/10 px-1.5 py-0.5 text-[11px] font-medium text-indigo-600 dark:text-indigo-300">{t('mcpLibrary.builtinBadge')}</span>
              <span className="shrink-0 rounded-full bg-gray-100 px-1.5 py-0.5 text-[11px] font-medium text-gray-600 dark:bg-gray-800 dark:text-gray-300">stdio</span>
            </div>
            <p className="mt-0.5 truncate text-xs text-gray-500 dark:text-gray-400">{t('mcpLibrary.builtinMemoryMcpDesc')}</p>
          </div>
        </div>
        <div className="mt-3 flex flex-wrap gap-1.5">
          {TARGETS.map((target) => {
            const status = memoryMcp[target.id as keyof typeof memoryMcp]
            const runtime = memoryMcpRuntime[target.id as keyof typeof memoryMcpRuntime]
            const configured = status?.installed ?? false
            const lastActivity = runtime?.last_tool_call_at ?? runtime?.last_initialize_at
            const recentActivity = Boolean(lastActivity && now - Date.parse(lastActivity) <= 5 * 60 * 1000 && now >= Date.parse(lastActivity))
            const tone = !configured
              ? 'border-gray-300 bg-gray-50 text-gray-500 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-400'
              : recentActivity
                ? 'border-sky-500/50 bg-sky-50 text-sky-700 dark:border-sky-500/30 dark:bg-sky-500/10 dark:text-sky-300'
                : 'border-emerald-500/50 bg-emerald-50 text-emerald-700 dark:border-emerald-500/30 dark:bg-emerald-500/10 dark:text-emerald-300'
            const dot = !configured ? 'bg-gray-400' : recentActivity ? 'bg-sky-500' : 'bg-emerald-500'
            return (
              <span key={target.id} className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium ${tone}`}>
                <span className={`h-1.5 w-1.5 rounded-full ${dot}`} />
                {target.label} · {t(configured ? 'mcpLibrary.stateInstalled' : 'mcpLibrary.stateMissing')}
              </span>
            )
          })}
        </div>
        <div className="mt-3 flex items-center gap-1.5">
          <button type="button" onClick={() => setExpanded(current => !current)}
            aria-expanded={expanded}
            className="inline-flex items-center gap-1 rounded-md border border-gray-300 px-2 py-1 text-[11px] font-medium text-gray-700 transition hover:bg-gray-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-800">
            {t(expanded ? 'mcpLibrary.observationCollapse' : 'mcpLibrary.manageAgents')}
          </button>
          <button type="button" onClick={async () => { await Promise.all([checkMemoryMcp(), checkMemoryMcpRuntime()]) }} disabled={loading}
            className="inline-flex items-center gap-1 rounded-md border border-gray-300 px-2 py-1 text-[11px] font-medium text-gray-700 transition hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-800">
            <RefreshCw size={11} className={loading ? 'animate-spin' : ''} />{t('common.refresh')}
          </button>
        </div>
        {expanded && <div className="mt-3 border-t border-gray-100 pt-2 dark:border-gray-800">
          <div className="space-y-2">
            {TARGETS.map((target) => {
              const status = memoryMcp[target.id as keyof typeof memoryMcp]
              const runtime = memoryMcpRuntime[target.id as keyof typeof memoryMcpRuntime]
              const configured = status?.installed ?? false
              const targetId = target.id as MemoryMcpTarget
              const working = memoryMcpAction === targetId
              const title = [
                status?.detail,
                runtime?.last_initialize_at ? t('mcpLibrary.memoryMcpLastInitialize', { time: new Date(runtime.last_initialize_at).toLocaleString() }) : t('mcpLibrary.memoryMcpNeverObserved'),
                runtime?.last_tool_call_at ? t('mcpLibrary.memoryMcpLastToolCall', { time: new Date(runtime.last_tool_call_at).toLocaleString() }) : '',
                runtime?.probe_state === 'not_probed' ? t('mcpLibrary.memoryMcpProbeNotRun') : '',
              ].filter(Boolean).join(' · ')
              return (
                <div key={target.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs" title={title}>
                  <span className="min-w-24 text-gray-700 dark:text-gray-300">{target.label}</span>
                  <span className={configured ? 'text-emerald-700 dark:text-emerald-300' : 'text-gray-500 dark:text-gray-400'}>
                    {t(configured ? 'mcpLibrary.stateInstalled' : 'mcpLibrary.memoryMcpNotConfigured')}
                  </span>
                  <button type="button" disabled={memoryMcpAction !== null || loading} onClick={async () => {
                    setMemoryMcpAction(targetId)
                    setMemoryMcpActionError('')
                    try {
                      if (configured) await uninstallMemoryMcp(targetId)
                      else await installMemoryMcp(targetId)
                      await Promise.all([checkMemoryMcp(), checkMemoryMcpRuntime()])
                      onNotice(t(configured ? 'mcpLibrary.memoryMcpRemovedToast' : 'mcpLibrary.memoryMcpInstalledToast', { label: target.label }))
                    } catch (error) { setMemoryMcpActionError(String(error)) }
                    finally { setMemoryMcpAction(null) }
                  }} className="ml-auto shrink-0 rounded-md border border-gray-300 px-2 py-1 text-[11px] font-medium text-gray-700 transition hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-800">{working ? <Loader2 size={12} className="animate-spin motion-reduce:animate-none" /> : t(configured ? 'mcpLibrary.memoryMcpRemove' : 'mcpLibrary.memoryMcpInstall')}</button>
                </div>
              )
            })}
          </div>
          {memoryMcpActionError && <p role="alert" className="mt-2 text-xs text-red-600 dark:text-red-400">{t('mcpLibrary.memoryMcpActionFailed', { error: memoryMcpActionError })}</p>}
          {memoryMcpRuntimeError && <p className="mt-1 text-xs text-red-600 dark:text-red-400">{t('mcpLibrary.memoryMcpRuntimeError', { error: memoryMcpRuntimeError })}</p>}
        </div>}
      </article>

      {/* 内置云端共享记忆 MCP 服务器（hivedock-memory-cloud） */}
      <article className="mb-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4 transition hover:border-[var(--app-control-bottom)]">
        <div className="flex flex-wrap items-start gap-3">
          <div className="rounded-lg bg-[var(--app-accent-soft)] p-2 text-[var(--app-accent)]">
            <Cloud size={16} aria-hidden="true" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="min-w-0 truncate font-mono text-sm font-semibold text-[var(--app-text)]">hivedock-memory-cloud</h3>
              <span className="shrink-0 rounded-lg bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--app-accent)]">{t('mcpLibrary.cloudBadge')}</span>
              <span className="shrink-0 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--app-secondary)]">Streamable HTTP</span>
              <span className={`inline-flex shrink-0 items-center gap-1.5 rounded-lg border px-2 py-0.5 text-[11px] font-medium ${cloudMcpStyle.pill}`}>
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
            <p className="mt-0.5 text-xs leading-5 text-[var(--app-secondary)]">{t('mcpLibrary.cloudMemoryMcpDesc')}</p>
          </div>
        </div>

        <div className="mt-3 space-y-2 text-xs">
          {!cloudStatus?.configured ? (
            <p className="text-[var(--app-secondary)]">{t('mcpLibrary.cloudMemoryMcpNotConfigured')}</p>
          ) : !cloudStatus.enabled ? (
            <p className="text-[var(--app-secondary)]">{t('memory.injection.cloudMcp.disabled')}</p>
          ) : cloudKind !== 'server' ? (
            <p className="text-[var(--app-secondary)]">{t('mcpLibrary.cloudMemoryMcpUnsupported', { target: t(cloudKindLabelKey(cloudKind)) })}</p>
          ) : (
            <>
              {cloudEndpoint && (
                <div className="flex flex-wrap items-center gap-2">
                  <code className="min-w-0 flex-1 truncate rounded border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2 py-1 text-[11px] text-[var(--app-text)]" title={cloudEndpoint}>
                    {cloudEndpoint}
                  </code>
                </div>
              )}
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
              {(cloudMcpState === 'zero_knowledge' || cloudMcpState === 'unsupported' || cloudMcpState === 'auth_error' || cloudMcpState === 'offline') && (
                <p role={cloudMcpState === 'auth_error' || cloudMcpState === 'offline' ? 'alert' : 'status'} className={`text-[11px] ${cloudMcpStyle.text}`}>
                  {t(`cloudVaultStatus.mcpLabel.${cloudMcpState}`)}
                  {cloudMcp?.error ? ` · ${cloudMcp.error}` : ''}
                </p>
              )}
            </>
          )}
        </div>

        <div className="mt-3 flex flex-wrap items-center gap-1.5">
          {cloudStatus?.configured && cloudStatus.enabled && cloudKind === 'server' && (
            <button
              type="button"
              disabled={cloudProbing}
              onClick={() => { void runCloudProbe({ force: true }) }}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] font-medium text-[var(--app-text)] transition hover:bg-[var(--app-hover)] disabled:opacity-50"
            >
              {cloudProbing ? <Loader2 size={11} className="animate-spin motion-reduce:animate-none" /> : <RefreshCw size={11} />}
              {t('mcpLibrary.cloudMemoryMcpCheck')}
            </button>
          )}
          {cloudEndpoint && (
            <>
              <button
                type="button"
                onClick={() => { void handleCloudCopy('endpoint', cloudEndpoint) }}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] font-medium text-[var(--app-text)] transition hover:bg-[var(--app-hover)]"
              >
                {copiedCloudKey === 'endpoint' ? <Check size={11} className="text-emerald-600" /> : <Copy size={11} />}
                {copiedCloudKey === 'endpoint' ? t('common.copied') : t('mcpLibrary.cloudMemoryMcpCopyEndpoint')}
              </button>
              <button
                type="button"
                onClick={() => { void handleCloudCopy('prompt', cloudPrompt) }}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] font-medium text-[var(--app-text)] transition hover:bg-[var(--app-hover)]"
              >
                {copiedCloudKey === 'prompt' ? <Check size={11} className="text-emerald-600" /> : <Copy size={11} />}
                {copiedCloudKey === 'prompt' ? t('common.copied') : t('mcpLibrary.cloudMemoryMcpCopyPrompt')}
              </button>
            </>
          )}
          {onOpenCloudSettings && (
            <button
              type="button"
              onClick={onOpenCloudSettings}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2 py-1 text-[11px] font-medium text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
            >
              <Settings2 size={11} />
              {t('mcpLibrary.cloudMemoryMcpOpenSettings')}
            </button>
          )}
        </div>
      </article>
    </>
  )
})
