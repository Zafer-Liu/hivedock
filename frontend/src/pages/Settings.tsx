import { useTranslation } from 'react-i18next'
import { invoke } from '@tauri-apps/api/core'
import { save, open } from '@tauri-apps/plugin-dialog'
import { Download, Upload, Loader2, CheckCircle2, AlertCircle, AlertTriangle, MinusCircle, Info, DatabaseBackup, Cloud, Timer, PanelBottomClose, Search, Globe, Palette } from 'lucide-react'
import { useState, useCallback, useEffect, type ReactNode } from 'react'
import { ThemeSettings } from '../components/ThemeSettings'
import { WindowBehaviorSettings } from '../features/desktop/WindowBehaviorSettings'
import { ProxySettings } from '../features/network/ProxySettings'
import { StorageMaintenanceCard } from '../features/settings/StorageMaintenanceCard'
import { LlmSettings } from './LlmSettings'
import { SemanticSearchSettings } from '../features/memory/SemanticSearchSettings'
import { ErrorRecovery } from '../components/ErrorRecovery'
import { BaiduVaultSetup } from '../components/BaiduVaultSetup'
import { useCloudVaultStore } from '../store/cloudVaultStore'
import type { CloudProbeStep, CloudVaultProbeResult, VaultKind } from '../types/cloudVault'

export type SettingsSection = 'general' | 'llm' | 'memory' | 'cloud'

export function Settings({ section, onOpenOnboarding }: {
  section: SettingsSection
  onOpenOnboarding: () => void
}) {
  const { t } = useTranslation()

  const sectionTitles: Record<SettingsSection, string> = {
    general: t('nav.settingsGeneral'),
    llm: t('nav.settingsLlm'),
    memory: t('nav.settingsMemory'),
    cloud: t('nav.settingsCloud'),
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-y-auto overscroll-contain bg-[var(--app-canvas)]">
      <div className="app-page-fluid py-6 lg:py-8 space-y-8">
      {/* Page header */}
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <h1 className="font-semibold text-[var(--app-text)]">
            {sectionTitles[section]}
          </h1>
          <p className="text-xs text-[var(--app-secondary)] mt-0.5">{t('settings.subtitle')}</p>
        </div>
        <button type="button" onClick={onOpenOnboarding} className="shrink-0 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)] focus-visible:outline-2 focus-visible:outline-[var(--app-focus)]">{t('onboarding.reopen')}</button>
      </div>

      {section === 'general' && (<>
      {/* Appearance & Theme */}
      <SettingsSection
        icon={<Palette size={15} className="text-[var(--app-accent)]" />}
        title={t('settings.theme.title')}
        desc={t('settings.theme.hint')}
      >
        <ThemeSettings />
      </SettingsSection>

      <SettingsSection
        icon={<PanelBottomClose size={15} className="text-[var(--app-accent)]" />}
        title={t('desktop.settingsTitle')}
        desc={t('desktop.settingsDescription')}
      >
        <Card><WindowBehaviorSettings /></Card>
      </SettingsSection>

      {/* Network proxy */}
      <SettingsSection
        icon={<Globe size={15} className="text-[var(--app-accent)]" />}
        title={t('settings.networkProxy.title')}
        desc={t('settings.networkProxy.hint')}
      >
        <Card><ProxySettings /></Card>
      </SettingsSection>

      {/* About */}
      <SettingsSection
        icon={<Info size={15} className="text-[var(--app-secondary)]" />}
        title={t('settings.sectionAbout')}
      >
        <Card>
        <div className="space-y-2">
          <AboutRow label={t('settings.aboutName')} value={t('app.title')} />
          <AboutRow label={t('settings.aboutLicense')} value="Apache 2.0" />
          <AboutRow
            label={t('settings.aboutSource')}
            value="GitHub"
            href="https://github.com/Zafer-Liu/hivedock"
          />
        </div>
        </Card>
      </SettingsSection>
      </>)}

      {section === 'llm' && (
        // No section header: the nav title already names this page, and
        // LlmSettings renders its own peer-level section headers.
        <LlmSettings embedded />
      )}

      {section === 'memory' && (<>
      <SettingsSection
        icon={<Search size={15} className="text-[var(--app-accent)]" />}
        title={t('settings.semanticSearch.title')}
        desc={t('settings.semanticSearch.hint')}
      >
        {/* No Card wrapper: the panel uses one banner + flat field groups,
            so an extra bordered box would read as a nested card. */}
        <SemanticSearchSettings />
      </SettingsSection>

      <hr className="border-[var(--app-stroke)]" />

      {/* Memory scheduled refresh */}
      <SettingsSection
        icon={<Timer size={15} className="text-[var(--app-accent)]" />}
        title={t('settings.memoryAutoRefresh.title')}
        desc={t('settings.memoryAutoRefresh.hint')}
      >
        <Card>
        <MemoryAutoRefreshSettings />
        </Card>
      </SettingsSection>
      </>)}

      {section === 'cloud' && (<>
      {/* Cloud Memory Vault */}
      <SettingsSection
        icon={<Cloud size={15} className="text-[var(--app-accent)]" />}
        title={t('settings.cloudVault.title')}
        desc={t('settings.cloudVault.hint')}
      >
        <Card>
        <CloudVaultSettings />
        </Card>
      </SettingsSection>

      <hr className="border-[var(--app-stroke)]" />

      {/* Backup & Restore */}
      <SettingsSection
        icon={<DatabaseBackup size={15} className="text-[var(--app-accent)]" />}
        title={t('settings.sectionBackup')}
        desc={t('settings.sectionBackupHint')}
      >
        <Card>
        <BackupRestore />
        </Card>
      </SettingsSection>

      <hr className="border-[var(--app-stroke)]" />

      {/* History Detail Archival & Main DB Compaction */}
      <SettingsSection
        icon={<DatabaseBackup size={15} className="text-[var(--app-accent)]" />}
        title={t('storageArchive.sectionTitle')}
        desc={t('storageArchive.sectionHint')}
      >
        <Card>
        <StorageMaintenanceCard />
        </Card>
      </SettingsSection>
      </>)}
      </div>
    </div>
  )
}

interface MemoryAutoRefreshView {
  enabled: boolean
  l2_days: number
  l3_days: number
}

/** 记忆定时重算：开关 + L2/L3 重建间隔（天）。改动即保存、即生效。 */
function MemoryAutoRefreshSettings() {
  const { t } = useTranslation()
  const [config, setConfig] = useState<MemoryAutoRefreshView | null>(null)
  const [draft, setDraft] = useState<{ l2: string; l3: string } | null>(null)
  const [working, setWorking] = useState(false)
  const [saved, setSaved] = useState(false)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    invoke<MemoryAutoRefreshView>('memory_auto_refresh_get')
      .then((loaded) => {
        setConfig(loaded)
        setDraft({ l2: String(loaded.l2_days), l3: String(loaded.l3_days) })
      })
      .catch((cause) => setError(String(cause)))
  }, [])

  async function save(next: Partial<MemoryAutoRefreshView>) {
    if (!config) return
    setWorking(true)
    setError(null)
    try {
      const merged = { ...config, ...next }
      // 后端收敛越界值后回传，输入框同步为生效值。
      const stored = await invoke<MemoryAutoRefreshView>('memory_auto_refresh_set', {
        enabled: merged.enabled,
        l2Days: merged.l2_days,
        l3Days: merged.l3_days,
      })
      setConfig(stored)
      setDraft({ l2: String(stored.l2_days), l3: String(stored.l3_days) })
      setSaved(true)
      setTimeout(() => setSaved(false), 2400)
    } catch (cause) {
      setError(String(cause))
    } finally {
      setWorking(false)
    }
  }

  /** 数字输入失焦/回车时提交；非法输入回退当前生效值。 */
  function commitDays(which: 'l2' | 'l3') {
    if (!config || !draft) return
    const current = which === 'l2' ? config.l2_days : config.l3_days
    const parsed = Number.parseInt(draft[which], 10)
    const value = Number.isFinite(parsed) && parsed > 0 ? parsed : current
    if (value === current) {
      setDraft({ ...draft, [which]: String(current) })
      return
    }
    void save(which === 'l2' ? { l2_days: value } : { l3_days: value })
  }

  if (!config && !error) {
    return <div className="flex items-center gap-2 text-xs text-[var(--app-secondary)]"><Loader2 size={14} className="animate-spin" />{t('common.loading')}</div>
  }

  return (
    <div className="space-y-3">
      <div className="flex items-start justify-between gap-4">
        <div>
          <div className="text-sm font-medium text-[var(--app-text)]">{t('settings.memoryAutoRefresh.enable')}</div>
          <p className="mt-0.5 text-xs leading-5 text-[var(--app-secondary)]">{t('settings.memoryAutoRefresh.enableHint')}</p>
        </div>
        <button
          type="button"
          role="switch"
          aria-checked={config?.enabled ?? false}
          aria-label={t('settings.memoryAutoRefresh.enable')}
          disabled={working || !config}
          onClick={() => { void save({ enabled: !(config?.enabled ?? false) }) }}
          className={`relative mt-0.5 h-6 w-11 shrink-0 rounded-full transition ${config?.enabled ? 'bg-[var(--app-accent)]' : 'bg-[var(--app-control-stroke)]'} disabled:opacity-50`}
        >
          <span className={`absolute top-0.5 h-5 w-5 rounded-full bg-white shadow-sm transition-all ${config?.enabled ? 'left-5.5' : 'left-0.5'}`} />
        </button>
      </div>

      {config?.enabled && draft && (
        <div className="grid gap-3 sm:grid-cols-2">
          <label className="block rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3">
            <span className="text-xs font-medium text-[var(--app-text)]">{t('settings.memoryAutoRefresh.l2Label')}</span>
            <div className="mt-1.5 flex items-center gap-2">
              <input
                type="number"
                min={1}
                max={90}
                value={draft.l2}
                disabled={working}
                spellCheck={false}
                onChange={(e) => { setDraft({ ...draft, l2: e.target.value }) }}
                onBlur={() => { commitDays('l2') }}
                onKeyDown={(e) => { if (e.key === 'Enter') { e.currentTarget.blur() } }}
                className="w-20 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1 text-sm text-[var(--app-text)] focus:border-[var(--app-accent)] focus:outline-none"
              />
              <span className="text-xs text-[var(--app-secondary)]">{t('settings.memoryAutoRefresh.daysUnit')}</span>
              {saved && <CheckCircle2 size={14} className="text-emerald-500" />}
            </div>
            <p className="mt-1.5 text-xs leading-4 text-[var(--app-secondary)]">{t('settings.memoryAutoRefresh.l2Hint')}</p>
          </label>
          <label className="block rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3">
            <span className="text-xs font-medium text-[var(--app-text)]">{t('settings.memoryAutoRefresh.l3Label')}</span>
            <div className="mt-1.5 flex items-center gap-2">
              <input
                type="number"
                min={1}
                max={365}
                value={draft.l3}
                disabled={working}
                spellCheck={false}
                onChange={(e) => { setDraft({ ...draft, l3: e.target.value }) }}
                onBlur={() => { commitDays('l3') }}
                onKeyDown={(e) => { if (e.key === 'Enter') { e.currentTarget.blur() } }}
                className="w-20 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1 text-sm text-[var(--app-text)] focus:border-[var(--app-accent)] focus:outline-none"
              />
              <span className="text-xs text-[var(--app-secondary)]">{t('settings.memoryAutoRefresh.daysUnit')}</span>
              {saved && <CheckCircle2 size={14} className="text-emerald-500" />}
            </div>
            <p className="mt-1.5 text-xs leading-4 text-[var(--app-secondary)]">{t('settings.memoryAutoRefresh.l3Hint')}</p>
          </label>
        </div>
      )}

      <p className="border-t border-[var(--app-stroke)] pt-3 text-xs leading-5 text-[var(--app-secondary)]">{t('settings.memoryAutoRefresh.footer')}</p>

      {error && (
        <div role="alert" className="flex items-start gap-2 text-xs text-red-600 dark:text-red-400">
          <AlertCircle size={14} className="mt-0.5 shrink-0" />
          <span className="break-all">{error}</span>
          <button type="button" onClick={() => { window.location.reload() }} className="ml-auto shrink-0 underline underline-offset-2">{t('common.retry')}</button>
        </div>
      )}
    </div>
  )
}

function SettingsSection({
  icon,
  title,
  desc,
  children,
}: {
  icon: ReactNode
  title: string
  desc?: string
  children: ReactNode
}) {
  return (
    <section className="space-y-3">
      <div className="flex items-center gap-2.5">
        <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md bg-[var(--app-layer)]">
          {icon}
        </div>
        <div>
          <h3 className="text-sm font-semibold text-[var(--app-text)]">{title}</h3>
          {desc && (
            <p className="text-xs leading-5 text-[var(--app-secondary)]">{desc}</p>
          )}
        </div>
      </div>
      {children}
    </section>
  )
}

function Card({ children }: { children: ReactNode }) {
  return (
    <div className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
      {children}
    </div>
  )
}

interface VaultSettingsView {
  kind: VaultKind
  url: string
  user: string
  enabled: boolean
  pat_set: boolean
  password_set: boolean
  endpoint: string
  region: string
  path_style: boolean
  auto_interval_min: number
  sync_models: boolean
  mcp_url: string
  mcp_pat_set: boolean
  mcp_oauth_client_id: string
  mcp_oauth_client_secret_set: boolean
}

type VaultStatus =
  | { kind: 'idle' }
  | { kind: 'working'; label: string }
  | { kind: 'success'; label: string; fromSave?: boolean }
  | { kind: 'error'; label: string }

function CloudVaultSettings() {
  const { t } = useTranslation()
  const [kind, setKind] = useState<VaultKind>('server')
  const [url, setUrl] = useState('')
  const [user, setUser] = useState('')
  const [pat, setPat] = useState('')
  const [password, setPassword] = useState('')
  const [passwordSet, setPasswordSet] = useState(false)
  const [autoInterval, setAutoInterval] = useState(0)
  const [enabled, setEnabled] = useState(false)
  const [syncModels, setSyncModels] = useState(false)
  const [patSet, setPatSet] = useState(false)
  const [endpoint, setEndpoint] = useState('')
  const [region, setRegion] = useState('')
  const [pathStyle, setPathStyle] = useState(false)
  const [mcpUrl, setMcpUrl] = useState('')
  const [mcpPat, setMcpPat] = useState('')
  const [mcpPatSet, setMcpPatSet] = useState(false)
  const [mcpOauthClientId, setMcpOauthClientId] = useState('')
  const [mcpOauthClientSecret, setMcpOauthClientSecret] = useState('')
  const [mcpOauthClientSecretSet, setMcpOauthClientSecretSet] = useState(false)
  const [status, setStatus] = useState<VaultStatus>({ kind: 'idle' })
  const [diag, setDiag] = useState<CloudVaultProbeResult | null>(null)
  const [baiduReady, setBaiduReady] = useState(false)
  const [deploying, setDeploying] = useState(false)
  const [loaded, setLoaded] = useState(false)
  /** 切换目标清空了已填字段，提示用户重填，填了地址就自动消失。 */
  const [refill, setRefill] = useState(false)

  useEffect(() => {
    invoke<VaultSettingsView>('cloud_vault_get_settings').then((v) => {
      setKind(v.kind ?? 'server')
      setUrl(v.url)
      setUser(v.user ?? '')
      setEnabled(v.enabled)
      setPatSet(v.pat_set)
      setPasswordSet(v.password_set)
      setEndpoint(v.endpoint ?? '')
      setRegion(v.region ?? '')
      setPathStyle(Boolean(v.path_style))
      setAutoInterval(v.auto_interval_min)
      setSyncModels(Boolean(v.sync_models))
      setMcpUrl(v.mcp_url ?? '')
      setMcpPatSet(Boolean(v.mcp_pat_set))
      setMcpOauthClientId(v.mcp_oauth_client_id ?? '')
      setMcpOauthClientSecretSet(Boolean(v.mcp_oauth_client_secret_set))
      setLoaded(true)
    })
  }, [])

  if (!loaded) {
    return <div className="text-xs text-gray-500">{t('settings.cloudVault.loading')}</div>
  }

  const isS3 = kind === 's3'
  const isWebdav = kind === 'webdav'
  const isBaidu = kind === 'baidu'
  const busy = deploying || status.kind === 'working'
  const actionsDisabled = busy || (isBaidu && !baiduReady)
  const urlLabel = isS3
    ? t('settings.cloudVault.urlS3')
    : isWebdav
      ? t('settings.cloudVault.urlWebdav')
      : t('settings.cloudVault.urlServer')
  const urlPlaceholder = isS3
    ? t('settings.cloudVault.urlPlaceholderS3')
    : isWebdav
      ? t('settings.cloudVault.urlPlaceholderWebdav')
      : 'http://192.168.x.x:8787'
  const secretLabel = isS3
    ? t('settings.cloudVault.secretS3')
    : isWebdav
      ? t('settings.cloudVault.secretWebdav')
      : t('settings.cloudVault.secretServer')

  const handleTest = async () => {
    setStatus({ kind: 'working', label: t('settings.cloudVault.testing') })
    setDiag(null)
    try {
      // When the field is blank, let the native process use the encrypted PAT
      // already stored locally. Never send a placeholder as a bearer token.
      const result = await invoke<CloudVaultProbeResult>('cloud_vault_probe', {
        kind,
        url,
        user: user || null,
        pat: pat || null,
        endpoint: isS3 ? endpoint : null,
        region: region || null,
        pathStyle,
        mcpUrl: kind !== 'server' ? mcpUrl : null,
        mcpPat: kind !== 'server' ? (mcpPat || null) : null,
        includeDisabled: true,
      })
      setDiag(result)
      if (result.state === 'online' && result.mcp.state === 'auth_error') {
        setStatus({
          kind: 'error',
          label: result.cloud_mcp_decrypt_ok === false
            ? t('settings.cloudVault.diag.mcpMismatchDesc')
            : (result.mcp.error ?? t('cloudVaultStatus.mcpLabel.auth_error')),
        })
      } else if (result.state === 'online' && result.mcp.state === 'offline') {
        setStatus({
          kind: 'error',
          label: result.mcp.error ?? t('cloudVaultStatus.mcpLabel.offline'),
        })
      } else if (result.state === 'online') {
        setStatus({
          kind: 'success',
          label:
            result.kind === 'server'
              ? t('settings.cloudVault.testOk', { version: result.server_version ?? 'unknown' })
              : t('settings.cloudVault.testOkTarget', {
                  message: result.steps.find((s) => s.id === 'connectivity')?.detail ?? '',
                }),
        })
      } else if (result.state === 'degraded') {
        setStatus({
          kind: 'success',
          label: t('cloudVaultStatus.label.degraded'),
        })
      } else {
        setStatus({
          kind: 'error',
          label: result.error ?? t(`cloudVaultStatus.label.${result.state}`),
        })
      }
    } catch (e) {
      setStatus({ kind: 'error', label: String(e) })
    }
  }

  const handleSave = async () => {
    // url 在后端是非 Option 的 String，留空保存会把已存地址覆盖成空串，库就变成「未配置」。
    if (!isBaidu && !url.trim()) {
      setStatus({ kind: 'error', label: t('settings.cloudVault.needUrl') })
      return
    }
    setStatus({ kind: 'working', label: t('settings.cloudVault.saving') })
    try {
      await invoke('cloud_vault_save_settings', {
        kind,
        url,
        user: user || null,
        pat: pat || null,
        password: password || null,
        endpoint: isS3 ? endpoint : null,
        region: region || null,
        pathStyle,
        autoIntervalMin: autoInterval,
        enabled,
        syncModels,
        mcpUrl: kind !== 'server' ? mcpUrl : null,
        mcpPat: kind !== 'server' ? (mcpPat || null) : null,
        mcpOauthClientId,
        mcpOauthClientSecret: mcpOauthClientSecret || null,
      })
      if (pat) {
        setPat('')
        setPatSet(true)
      }
      if (password) {
        setPassword('')
        setPasswordSet(true)
      }
      if (kind !== 'server') {
        if (!mcpUrl.trim()) {
          setMcpPat('')
          setMcpPatSet(false)
        } else if (mcpPat) {
          setMcpPat('')
          setMcpPatSet(true)
        }
      }
      if (mcpOauthClientSecret) {
        setMcpOauthClientSecret('')
      }
      setRefill(false)
      setDiag((curr) => (curr && curr.state === 'online' && curr.mcp.state !== 'auth_error' && curr.mcp.state !== 'offline' ? curr : null))
      void invoke<VaultSettingsView>('cloud_vault_get_settings')
        .then((saved) => {
          if (kind === 'server') {
            setUrl(saved.url)
          }
          setMcpOauthClientId(saved.mcp_oauth_client_id ?? '')
          setMcpOauthClientSecretSet(Boolean(saved.mcp_oauth_client_secret_set))
        })
        .catch(() => {})
      setStatus({ kind: 'success', label: t('settings.cloudVault.saved'), fromSave: true })
      // Reset stale probe/sync error state and re-probe against the newly saved configuration.
      void useCloudVaultStore.getState().resetAfterSettingsSaved()
    } catch (e) {
      setStatus({ kind: 'error', label: String(e) })
    }
  }

  return (
    <div className="space-y-3">
      <div className="space-y-1.5">
        <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
          {t('settings.cloudVault.target')}
        </label>
        <div className="grid grid-cols-2 gap-1 rounded-lg bg-gray-100 p-1 sm:grid-cols-4 dark:bg-gray-800">
          {(
            [
              ['server', t('settings.cloudVault.kindServer')],
              ['webdav', t('settings.cloudVault.kindWebdav')],
              ['s3', t('settings.cloudVault.kindS3')],
              ['baidu', t('settings.cloudVault.kindBaidu')],
            ] as [VaultKind, string][]
          ).map(([value, label]) => (
            <button
              key={value}
              type="button"
              aria-pressed={kind === value}
              disabled={busy}
              onClick={() => {
                if (value === kind) return
                setKind(value)
                setBaiduReady(false)
                setStatus({ kind: 'idle' })
                setDiag(null)
                // 换目标就换语义：server 的 http://192.168.x.x:8787 落到 S3::new 里只会报
                // 一句莫名其妙的地址错误，WebDAV 用户名也不是 Access Key ID。留空让用户重填，
                // 免得旧目标的脏值被静默提交给后端。
                const hadValues = Boolean(url || user || endpoint || region || pathStyle)
                setUrl('')
                setUser('')
                setEndpoint('')
                setRegion('')
                setPathStyle(false)
                // 已保存的凭据只属于切换前的目标：换目标后必须重填，否则后端会拿
                // 旧的 PAT 去当坚果云密码。同步密码是加密密钥，与目标无关，保留。
                setPat('')
                setPatSet(false)
                setRefill(hadValues)
              }}
              className={`flex-1 rounded-lg px-2 py-1 text-xs font-medium transition ${
                kind === value
                  ? 'bg-[var(--app-surface)] text-[var(--app-accent)] shadow-sm'
                  : 'text-[var(--app-secondary)] hover:text-[var(--app-text)]'
              }`}
            >
              {label}
            </button>
          ))}
        </div>
        {isWebdav && (
          <p className="text-xs text-gray-500 dark:text-gray-400">{t('settings.cloudVault.webdavHint')}</p>
        )}
        {isS3 && (
          <p className="text-xs text-gray-500 dark:text-gray-400">{t('settings.cloudVault.s3Hint')}</p>
        )}
        {refill && !isBaidu && !url.trim() && (
          <p className="text-xs text-amber-600 dark:text-amber-400">
            {t('settings.cloudVault.refillHint')}
          </p>
        )}
      </div>
      {isBaidu ? <BaiduVaultSetup onReady={setBaiduReady} onBusy={setDeploying} /> : <>
      <div className="space-y-1.5">
        <label className="text-xs font-medium text-gray-600 dark:text-gray-300">{urlLabel}</label>
        <input
          value={url}
          onChange={(e) => { setUrl(e.target.value); setDiag(null) }}
          placeholder={urlPlaceholder}
          className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
        />
      </div>
      {kind !== 'server' && (
        <div className="space-y-1.5">
          <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
            {isS3 ? t('settings.cloudVault.userS3') : t('settings.cloudVault.userWebdav')}
          </label>
          <input
            value={user}
            onChange={(e) => { setUser(e.target.value); setDiag(null) }}
            placeholder={isS3 ? 'AKIA...' : t('settings.cloudVault.userPlaceholderWebdav')}
            className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
          />
        </div>
      )}
      <div className="space-y-1.5">
        <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
          {secretLabel}
          {patSet && !pat && (
            <span className="ml-2 font-normal text-green-600 dark:text-green-400">
              {t('settings.cloudVault.patSaved')}
            </span>
          )}
          {!patSet && (
            <span className="ml-2 font-normal text-amber-600 dark:text-amber-400">
              {t('settings.cloudVault.passwordNotSet')}
            </span>
          )}
        </label>
        <input
          value={pat}
          onChange={(e) => { setPat(e.target.value); setDiag(null) }}
          type="password"
          placeholder={patSet ? '••••••••' : t('settings.cloudVault.secretPlaceholder')}
          className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
        />
      </div>
      {isS3 && (
        <>
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
              {t('settings.cloudVault.endpointS3')}
            </label>
            <input
              value={endpoint}
              onChange={(e) => { setEndpoint(e.target.value); setDiag(null) }}
              placeholder={t('settings.cloudVault.endpointPlaceholder')}
              className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
            />
          </div>
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
              {t('settings.cloudVault.regionS3')}
            </label>
            <input
              value={region}
              onChange={(e) => { setRegion(e.target.value); setDiag(null) }}
              placeholder="us-east-1 / auto"
              className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
            />
          </div>
          <label className="flex items-center gap-2 text-xs text-gray-600 dark:text-gray-300">
            <input
              type="checkbox"
              checked={pathStyle}
              onChange={(e) => { setPathStyle(e.target.checked); setDiag(null) }}
              className="h-3.5 w-3.5 rounded border-gray-300"
            />
            {t('settings.cloudVault.pathStyleS3')}
          </label>
        </>
      )}
      </>}
      {kind === 'server' && (
        <div className="space-y-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3">
          <div>
            <p className="text-xs font-medium text-[var(--app-text)]">
              {t('settings.cloudVault.oauthSectionTitle')}
            </p>
            <p className="mt-0.5 text-[11px] text-[var(--app-secondary)]">
              {t('settings.cloudVault.oauthSectionHint')}
            </p>
          </div>
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
              {t('settings.cloudVault.oauthClientId')}
            </label>
            <input
              value={mcpOauthClientId}
              onChange={(e) => { setMcpOauthClientId(e.target.value) }}
              placeholder={t('settings.cloudVault.oauthClientIdPlaceholder')}
              className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
            />
          </div>
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
              {t('settings.cloudVault.oauthClientSecret')}
              {mcpOauthClientSecretSet && !mcpOauthClientSecret && (
                <span className="ml-2 font-normal text-green-600 dark:text-green-400">
                  {t('settings.cloudVault.patSaved')}
                </span>
              )}
            </label>
            <input
              value={mcpOauthClientSecret}
              onChange={(e) => { setMcpOauthClientSecret(e.target.value) }}
              type="password"
              placeholder={mcpOauthClientSecretSet ? '••••••••' : t('settings.cloudVault.secretPlaceholder')}
              className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
            />
          </div>
        </div>
      )}
      {kind !== 'server' && (
        <div className="space-y-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3">
          <div>
            <p className="text-xs font-medium text-[var(--app-text)]">
              {t('settings.cloudVault.bridgeMcpTitle')}
            </p>
            <p className="mt-0.5 text-[11px] text-[var(--app-secondary)]">
              {t('settings.cloudVault.bridgeMcpHint')}
            </p>
          </div>
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
              {t('settings.cloudVault.bridgeMcpUrl')}
            </label>
            <input
              value={mcpUrl}
              onChange={(e) => { setMcpUrl(e.target.value); setDiag(null) }}
              placeholder="https://your-mcp.example.com"
              className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
            />
          </div>
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
              {t('settings.cloudVault.bridgeMcpPat')}
              {mcpPatSet && !mcpPat && (
                <span className="ml-2 font-normal text-green-600 dark:text-green-400">
                  {t('settings.cloudVault.patSaved')}
                </span>
              )}
            </label>
            <input
              value={mcpPat}
              onChange={(e) => { setMcpPat(e.target.value); setDiag(null) }}
              type="password"
              placeholder={mcpPatSet ? '••••••••' : t('settings.cloudVault.secretPlaceholder')}
              className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
            />
          </div>
          <div className="space-y-2 border-t border-[var(--app-stroke)] pt-2">
            <div>
              <p className="text-xs font-medium text-[var(--app-text)]">
                {t('settings.cloudVault.oauthSectionTitle')}
              </p>
              <p className="mt-0.5 text-[11px] text-[var(--app-secondary)]">
                {t('settings.cloudVault.oauthSectionHint')}
              </p>
            </div>
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
                {t('settings.cloudVault.oauthClientId')}
              </label>
              <input
                value={mcpOauthClientId}
                onChange={(e) => { setMcpOauthClientId(e.target.value) }}
                placeholder={t('settings.cloudVault.oauthClientIdPlaceholder')}
                className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
              />
            </div>
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
                {t('settings.cloudVault.oauthClientSecret')}
                {mcpOauthClientSecretSet && !mcpOauthClientSecret && (
                  <span className="ml-2 font-normal text-green-600 dark:text-green-400">
                    {t('settings.cloudVault.patSaved')}
                  </span>
                )}
              </label>
              <input
                value={mcpOauthClientSecret}
                onChange={(e) => { setMcpOauthClientSecret(e.target.value) }}
                type="password"
                placeholder={mcpOauthClientSecretSet ? '••••••••' : t('settings.cloudVault.secretPlaceholder')}
                className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
              />
            </div>
          </div>
        </div>
      )}
      <div className="space-y-1.5">
        <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
          {t('settings.cloudVault.password')}
          {passwordSet && !password ? (
            <span className="ml-2 font-normal text-green-600 dark:text-green-400">
              {t('settings.cloudVault.patSaved')}
            </span>
          ) : !passwordSet ? (
            <span className="ml-2 font-normal text-amber-600 dark:text-amber-400">
              {t('settings.cloudVault.passwordNotSet')}
            </span>
          ) : null}
        </label>
        <input
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          type="password"
          placeholder={passwordSet ? '••••••••' : t('settings.cloudVault.passwordPlaceholder')}
          className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-sm text-[var(--app-text)] outline-none focus:border-[var(--app-accent)]"
        />
      </div>
      <div className="space-y-1.5">
        <label className="text-xs font-medium text-gray-600 dark:text-gray-300">
          {t('settings.cloudVault.autoInterval')}
        </label>
        <select
          aria-label={t('settings.cloudVault.autoInterval')}
          value={autoInterval}
          onChange={(e) => setAutoInterval(Number(e.target.value))}
          className="w-full rounded-lg border border-gray-200 bg-white px-3 py-1.5 text-sm text-gray-900 outline-none dark:border-gray-700 dark:bg-gray-800 dark:text-gray-100"
        >
          {[0, 5, 15, 30, 60, 360].map((min) => (
            <option key={min} value={min}>
              {min === 0
                ? t('settings.cloudVault.autoOff')
                : t('settings.cloudVault.autoEvery', { min })}
            </option>
          ))}
        </select>
      </div>
      <label className="flex items-center gap-2 text-xs text-gray-600 dark:text-gray-300">
        <input
          type="checkbox"
          checked={enabled}
          onChange={(e) => setEnabled(e.target.checked)}
          className="h-3.5 w-3.5 rounded border-gray-300"
        />
        {t('settings.cloudVault.enable')}
      </label>
      <label className="flex items-center gap-2 text-xs text-gray-600 dark:text-gray-300">
        <input
          type="checkbox"
          checked={syncModels}
          onChange={(e) => setSyncModels(e.target.checked)}
          className="h-3.5 w-3.5 rounded border-gray-300"
        />
        {t('settings.cloudVault.syncModels')}
      </label>
      <p className="text-xs text-gray-500 dark:text-gray-400">{t('settings.cloudVault.syncModelsHint')}</p>
      <div className="flex flex-wrap gap-2">
        <button
          onClick={handleTest}
          disabled={actionsDisabled}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-40"
        >
          {status.kind === 'working' ? <Loader2 size={14} className="animate-spin motion-reduce:animate-none" /> : <Cloud size={14} />}
          {t('settings.cloudVault.test')}
        </button>
        <button
          onClick={handleSave}
          disabled={busy || (isBaidu && enabled && !baiduReady)}
          className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-40"
        >
          {t('settings.cloudVault.save')}
        </button>
      </div>
      {diag && diag.steps.length > 0 && (
        <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
          <div className="mb-2 flex items-center justify-between gap-2">
            <span className="font-semibold text-[var(--app-text)]">{t('settings.cloudVault.diag.title')}</span>
            <span className="text-[11px] text-[var(--app-secondary)]">
              {t('settings.cloudVault.diag.checkedAt', { time: new Date(diag.checked_at).toLocaleTimeString() })}
            </span>
          </div>
          <ol className="space-y-2">
            {diag.steps.map((step: CloudProbeStep) => {
              const title = step.id === 'connectivity'
                ? t('settings.cloudVault.diag.stepConnectivity')
                : step.id === 'auth'
                  ? t('settings.cloudVault.diag.stepAuth')
                  : t('settings.cloudVault.diag.stepMcp')
              const statusLabel = step.status === 'ok'
                ? t('settings.cloudVault.diag.statusOk')
                : step.status === 'warn'
                  ? t('settings.cloudVault.diag.statusWarn')
                  : step.status === 'error'
                    ? t('settings.cloudVault.diag.statusError')
                    : t('settings.cloudVault.diag.statusSkipped')
              const icon = step.status === 'ok'
                ? <CheckCircle2 size={14} className="mt-0.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                : step.status === 'warn'
                  ? <AlertTriangle size={14} className="mt-0.5 shrink-0 text-amber-600 dark:text-amber-400" />
                  : step.status === 'error'
                    ? <AlertCircle size={14} className="mt-0.5 shrink-0 text-red-600 dark:text-red-400" />
                    : <MinusCircle size={14} className="mt-0.5 shrink-0 text-[var(--app-secondary)]" />
              const badgeClass = step.status === 'ok'
                ? 'text-emerald-700 dark:text-emerald-300'
                : step.status === 'warn'
                  ? 'text-amber-700 dark:text-amber-300'
                  : step.status === 'error'
                    ? 'text-red-700 dark:text-red-300'
                    : 'text-[var(--app-secondary)]'
              let desc: string | null = null
              if (step.id === 'connectivity') {
                desc = step.status === 'error'
                  ? t('settings.cloudVault.diag.connErrorDesc', { detail: step.detail ?? '' })
                  : step.detail
              } else if (step.id === 'auth') {
                desc = step.status === 'ok'
                  ? t('settings.cloudVault.diag.authOkDesc')
                  : step.status === 'skipped'
                    ? t('settings.cloudVault.diag.authSkippedDesc')
                    : t('settings.cloudVault.diag.authErrorDesc', { detail: step.detail ?? '' })
              } else if (step.id === 'mcp') {
                desc = step.status === 'ok'
                  ? t('settings.cloudVault.diag.mcpOkSummary', {
                      server: diag.mcp.server_name ?? 'hivedock-memory-cloud',
                      protocol: diag.mcp.protocol_version ?? '2025-03-26',
                      count: diag.mcp.tools.length,
                      ms: diag.mcp.latency_ms ?? 0,
                    })
                  : step.status === 'warn'
                    ? (diag.mcp.state === 'unsupported'
                        ? t('settings.cloudVault.diag.mcpUnsupportedDesc', { detail: step.detail ?? 'HTTP 404' })
                        : t('settings.cloudVault.diag.mcpZeroKnowledgeDesc'))
                    : step.status === 'skipped'
                      ? t('settings.cloudVault.diag.mcpSkippedDesc')
                      : (diag.mcp.state === 'auth_error' && diag.cloud_mcp_decrypt_ok === false
                          ? t('settings.cloudVault.diag.mcpMismatchDesc')
                          : (step.detail ?? diag.mcp.error ?? t(diag.mcp.state === 'auth_error' ? 'cloudVaultStatus.mcpLabel.auth_error' : 'cloudVaultStatus.mcpLabel.offline')))
              }
              return (
                <li key={step.id} className="flex items-start gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-2">
                  {icon}
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-medium text-[var(--app-text)]">{title}</span>
                      <span className={`shrink-0 font-medium ${badgeClass}`}>{statusLabel}</span>
                    </div>
                    {desc && <p className="mt-0.5 break-all text-[11px] text-[var(--app-secondary)]">{desc}</p>}
                  </div>
                </li>
              )
            })}
          </ol>
          {diag.state === 'online' && !passwordSet && !password.trim() && (
            <div role="status" className="mt-2 flex items-start gap-2 rounded-lg border border-amber-500/25 bg-amber-500/10 px-2.5 py-2 text-[11px] text-amber-800 dark:text-amber-200">
              <AlertTriangle size={13} className="mt-0.5 shrink-0" />
              <span>{t('settings.cloudVault.diag.passwordMissingWarn')}</span>
            </div>
          )}
          {(diag.state === 'offline' || diag.state === 'auth_error' || diag.mcp.state === 'offline' || diag.mcp.state === 'auth_error') && (
            <ErrorRecovery disabled={actionsDisabled} onRetry={() => { void handleTest() }} />
          )}
        </div>
      )}
      {status.kind === 'success' && (status.fromSave || !diag) && (
        <div className="flex items-start gap-2 text-xs text-emerald-600 dark:text-emerald-400">
          <CheckCircle2 size={14} className="mt-0.5 shrink-0" />
          <span>{status.label}</span>
        </div>
      )}
      {status.kind === 'error' && (!diag || diag.steps.length === 0) && (
        <div role="alert" className="flex items-start gap-2 text-xs text-red-600 dark:text-red-400">
          <AlertCircle size={14} className="mt-0.5 shrink-0" />
          <div className="min-w-0 flex-1">
            <p className="break-all">{status.label}</p>
            <ErrorRecovery disabled={actionsDisabled} onRetry={() => { void handleTest() }} />
          </div>
        </div>
      )}
      <p className="text-xs text-gray-500 dark:text-gray-400">
        {t('settings.cloudVault.passwordStoreHint')}
      </p>
    </div>
  )
}

function AboutRow({
  label,
  value,
  href,
}: {
  label: string
  value: string
  href?: string
}) {
  return (
    <div className="flex items-center justify-between text-sm">
      <span className="text-gray-500 dark:text-gray-400">{label}</span>
      {href ? (
        <a
          href={href}
          target="_blank"
          rel="noreferrer"
          className="font-medium text-blue-600 hover:underline dark:text-blue-400"
        >
          {value}
        </a>
      ) : (
        <span className="font-medium text-gray-900 dark:text-gray-100">{value}</span>
      )}
    </div>
  )
}

interface ExportManifest {
  version: number
  created_at: string
  app_version: string
  tables: string[]
  skill_count: number
  backup_count: number
}

interface ImportResult {
  tables_restored: number
  skills_restored: number
  backups_restored: number
  app_restart_required: boolean
}

type Status =
  | { kind: 'idle' }
  | { kind: 'working'; label: string }
  | { kind: 'success'; label: string }
  | { kind: 'error'; label: string }

function BackupRestore() {
  const { t } = useTranslation()
  const [status, setStatus] = useState<Status>({ kind: 'idle' })

  const handleExport = useCallback(async () => {
    setStatus({ kind: 'working', label: t('backup.exporting') })
    try {
      const path = await save({
        title: t('backup.exportTitle'),
        defaultPath: 'hivedock-backup.zip',
        filters: [{ name: 'ZIP', extensions: ['zip'] }],
      })
      if (!path) {
        setStatus({ kind: 'idle' })
        return
      }
      const manifest = await invoke<ExportManifest>('config_export', { destPath: path })
      setStatus({
        kind: 'success',
        label: t('backup.exportDone', {
          tables: manifest.tables.length,
          skills: manifest.skill_count,
          backups: manifest.backup_count,
        }),
      })
    } catch (e) {
      setStatus({ kind: 'error', label: String(e) })
    }
  }, [t])

  const handleImport = useCallback(async () => {
    setStatus({ kind: 'working', label: t('backup.importing') })
    try {
      const path = await open({
        title: t('backup.importTitle'),
        filters: [{ name: 'ZIP', extensions: ['zip'] }],
        multiple: false,
        directory: false,
      })
      if (!path || typeof path !== 'string') {
        setStatus({ kind: 'idle' })
        return
      }
      const result = await invoke<ImportResult>('config_import', { sourcePath: path })
      setStatus({
        kind: 'success',
        label: t('backup.importDone', {
          tables: result.tables_restored,
          skills: result.skills_restored,
          backups: result.backups_restored,
        }),
      })
    } catch (e) {
      setStatus({ kind: 'error', label: String(e) })
    }
  }, [t])

  const busy = status.kind === 'working'

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap gap-2">
        <button
          onClick={handleExport}
          disabled={busy}
          className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-500 disabled:opacity-40"
        >
          {busy ? <Loader2 size={14} className="animate-spin" /> : <Download size={14} />}
          {t('backup.export')}
        </button>
        <button
          onClick={handleImport}
          disabled={busy}
          className="inline-flex items-center gap-1.5 rounded-lg border border-gray-200 px-3 py-1.5 text-xs font-medium text-gray-600 hover:bg-gray-50 disabled:opacity-40 dark:border-gray-700 dark:text-gray-300 dark:hover:bg-gray-800"
        >
          {busy ? <Loader2 size={14} className="animate-spin" /> : <Upload size={14} />}
          {t('backup.import')}
        </button>
      </div>

      {status.kind === 'success' && (
        <div className="flex items-start gap-2 text-xs text-green-600 dark:text-green-400">
          <CheckCircle2 size={14} className="mt-0.5 shrink-0" />
          <span>{status.label}</span>
        </div>
      )}
      {status.kind === 'error' && (
        <div role="alert" className="flex items-start gap-2 text-xs text-red-600 dark:text-red-400">
          <AlertCircle size={14} className="mt-0.5 shrink-0" />
          <div className="min-w-0 flex-1">
            <p className="break-all">{status.label}</p>
            <ErrorRecovery error={status.label} />
          </div>
        </div>
      )}
      {status.kind === 'working' && (
        <div className="flex items-center gap-2 text-xs text-gray-500">
          <Loader2 size={14} className="animate-spin" />
          <span>{status.label}</span>
        </div>
      )}

      <p className="text-xs text-gray-500 dark:text-gray-400">{t('backup.importWarning')}</p>
    </div>
  )
}
