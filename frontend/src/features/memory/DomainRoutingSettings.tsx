import { useCallback, useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { useTranslation } from 'react-i18next'
import { Brain, CheckCircle2, Loader2, Pencil, Plus, RefreshCw, Trash2, X } from 'lucide-react'
import { useConfirmDialog } from '../../components/ConfirmDialog'
import { Combobox } from '../../components/Combobox'
import { useMemoryStore } from '../../store/memoryStore'
import {
  ModelProxyControl,
  normalizeModelProxy,
  type ModelProxyConfig,
} from '../network/ModelProxyControl'

type DecisionProvider = 'jev' | 'ollama'

type DomainConfig = {
  enabled: boolean
  provider: DecisionProvider
  endpoint: string
  model: string
  has_api_key: boolean
  key_source: string
  timeout_ms: number
  tag_threshold: number
  route_threshold: number
  second_threshold: number
  proxy: ModelProxyConfig
}

type Domain = {
  id: string
  name: string
  kind: string
  description: string
  aliases: string[]
  enabled: boolean
  memory_count: number
}

type DomainDraft = {
  id: string | null
  name: string
  description: string
  aliases: string
  enabled: boolean
}

const EMPTY_DOMAIN: DomainDraft = { id: null, name: '', description: '', aliases: '', enabled: true }

const inputClass = 'mt-1.5 w-full min-w-0 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-2 text-sm text-[var(--app-text)] placeholder:text-[var(--app-secondary)]/70 focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'
const labelClass = 'block text-xs font-medium text-[var(--app-secondary)]'
const primaryBtnClass = 'inline-flex items-center gap-1.5 rounded-md bg-[var(--app-accent)] px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'
const secondaryBtnClass = 'inline-flex items-center gap-1.5 rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'

export function DomainRoutingSettings() {
  const { t } = useTranslation()
  const { confirm, confirmDialog } = useConfirmDialog()
  const [config, setConfig] = useState<DomainConfig | null>(null)
  const [domains, setDomains] = useState<Domain[]>([])
  const [models, setModels] = useState<string[]>([])
  const [apiKey, setApiKey] = useState('')
  const [busy, setBusy] = useState<'save' | 'test' | 'models' | 'domain' | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [domainDraft, setDomainDraft] = useState<DomainDraft | null>(null)

  const loadOllamaModels = useCallback(async (baseUrl: string) => {
    const result = await invoke<{ models: { name: string }[] }>('test_ollama_connection', { baseUrl })
    setModels(result.models.map((model) => model.name))
  }, [])

  useEffect(() => {
    let mounted = true
    void Promise.all([
      invoke<DomainConfig>('memory_domain_config_get'),
      invoke<Domain[]>('memory_domain_list'),
    ]).then(([nextConfig, nextDomains]) => {
      if (!mounted) return
      setConfig({ ...nextConfig, proxy: normalizeModelProxy(nextConfig.proxy) })
      setDomains(nextDomains)
      if (nextConfig.provider === 'ollama') {
        void loadOllamaModels(nextConfig.endpoint).catch(() => {})
      }
    }).catch((reason) => {
      if (mounted) setError(String(reason))
    })
    return () => { mounted = false }
  }, [loadOllamaModels])

  function updateConfig(patch: Partial<DomainConfig>) {
    setConfig((current) => current ? { ...current, ...patch } : current)
  }

  function changeProvider(provider: DecisionProvider) {
    if (!config || provider === config.provider) return
    setError(null)
    setNotice(null)
    if (provider === 'jev') {
      updateConfig({
        provider,
        endpoint: 'https://api.typesafe.ai/v1/systemone',
        model: 'jev-latest',
        timeout_ms: 8000,
      })
      return
    }
    updateConfig({ provider, endpoint: 'http://localhost:11434', model: '', timeout_ms: 30000 })
    void invoke<{ base_url: string }>('ollama_config_get').then(async (ollama) => {
      setConfig((current) => current?.provider === 'ollama'
        && current.endpoint === 'http://localhost:11434'
        ? { ...current, endpoint: ollama.base_url }
        : current)
      await loadOllamaModels(ollama.base_url)
    }).catch((reason) => setError(String(reason)))
  }

  async function saveConfig() {
    if (!config) return null
    const saved = await invoke<DomainConfig>('memory_domain_config_set', {
      update: {
        enabled: config.enabled,
        provider: config.provider,
        endpoint: config.endpoint,
        model: config.model,
        api_key: apiKey.trim() || null,
        clear_api_key: false,
        timeout_ms: config.timeout_ms,
        tag_threshold: config.tag_threshold,
        route_threshold: config.route_threshold,
        second_threshold: config.second_threshold,
        proxy: normalizeModelProxy(config.proxy),
      },
    })
    setConfig({ ...saved, proxy: normalizeModelProxy(saved.proxy) })
    setApiKey('')
    return saved
  }

  async function run(action: 'save' | 'test') {
    if (busy) return
    setBusy(action)
    setError(null)
    setNotice(null)
    try {
      const saved = await saveConfig()
      if (!saved) return
      if (action === 'save') {
        setNotice(t('memory.domainSaved'))
      } else {
        const result = await invoke<{ model: string; probability: number }>('memory_domain_config_test')
        setNotice(t('memory.domainTestSucceeded', { model: result.model }))
      }
    } catch (reason) {
      setError(String(reason))
    } finally {
      setBusy(null)
    }
  }

  async function saveDomain() {
    if (!domainDraft || busy) return
    setBusy('domain')
    setError(null)
    setNotice(null)
    try {
      await invoke('memory_domain_upsert', {
        input: {
          id: domainDraft.id,
          name: domainDraft.name,
          description: domainDraft.description,
          aliases: domainDraft.aliases.split(/[,，]/).map((alias) => alias.trim()).filter(Boolean),
          enabled: domainDraft.enabled,
        },
      })
      await useMemoryStore.getState().invalidateMemoryViews()
      setDomains(await invoke<Domain[]>('memory_domain_list'))
      setDomainDraft(null)
      setNotice(t('memory.domainTopicSaved'))
    } catch (reason) {
      setError(String(reason))
    } finally {
      setBusy(null)
    }
  }

  async function deleteDomain(domain: Domain) {
    if (busy) return
    if (!(await confirm({
      title: t('memory.domainDeleteTitle'),
      message: t('memory.domainDeleteConfirm', { name: domain.name }),
      detailLines: [
        { label: t('memory.domainName'), value: domain.name },
        { label: t('memory.domainDeleteAssociated'), value: String(domain.memory_count) },
      ],
      confirmLabel: t('common.delete'),
      tone: 'danger',
    }))) return
    setBusy('domain')
    setError(null)
    setNotice(null)
    try {
      await invoke('memory_domain_delete', { id: domain.id })
      await useMemoryStore.getState().invalidateMemoryViews()
      setDomains(await invoke<Domain[]>('memory_domain_list'))
      if (domainDraft?.id === domain.id) setDomainDraft(null)
      setNotice(t('memory.domainTopicDeleted', { name: domain.name }))
    } catch (reason) {
      setError(String(reason))
    } finally {
      setBusy(null)
    }
  }

  if (!config) {
    return error
      ? <p role="alert" className="rounded-md bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300">{error}</p>
      : <Loader2 size={15} className="animate-spin text-[var(--app-accent)]" />
  }
  const canDecide = config.provider === 'ollama'
    ? !!config.model.trim()
    : config.has_api_key || !!apiKey.trim()

  return (
    <section className="space-y-3">
      {/* Section header outside card, matching SettingsSection & Memory Extraction */}
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <Brain size={15} className="shrink-0 text-[var(--app-accent)]" aria-hidden="true" />
            <h3 className="text-sm font-semibold text-[var(--app-text)]">{t('memory.domainTitle')}</h3>
          </div>
          <p className="mt-1 text-xs leading-5 text-[var(--app-secondary)]">{t('memory.domainHint')}</p>
        </div>
        <span className={`shrink-0 rounded-full px-2.5 py-0.5 text-xs font-medium ${
          config.enabled
            ? 'bg-green-500/12 text-green-700 dark:text-green-400'
            : 'border border-[var(--app-stroke)] bg-[var(--app-layer)] text-[var(--app-secondary)]'
        }`}>
          {config.enabled ? t('memory.ingestOn') : t('memory.ingestOff')}
        </span>
      </div>

      <div className="overflow-hidden rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)]">
        {/* Enable switch row */}
        <div className="flex items-center justify-between gap-4 border-b border-[var(--app-stroke)] px-4 py-3">
          <span className="text-sm font-medium text-[var(--app-text)]">{t('memory.domainEnable')}</span>
          <button
            type="button"
            role="switch"
            aria-checked={config.enabled}
            aria-label={t('memory.domainEnable')}
            disabled={busy !== null}
            onClick={() => updateConfig({ enabled: !config.enabled })}
            className={`relative h-5 w-9 shrink-0 overflow-hidden rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50 ${config.enabled ? 'bg-[var(--app-accent)]' : 'bg-[var(--app-control-stroke)]'}`}
          >
            <span className={`absolute left-0.5 top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${config.enabled ? 'translate-x-4' : 'translate-x-0'}`} />
          </button>
        </div>

        {/* Model & connection settings */}
        <div className="space-y-4 p-4">
          {config.provider === 'ollama' && (
            <p className="rounded-md bg-[var(--app-layer)] px-3 py-2 text-xs leading-5 text-[var(--app-secondary)]">
              {t('memory.domainPrivacyOllama')}
            </p>
          )}

          <div className="grid gap-3 md:grid-cols-2">
            <label className={labelClass}>{t('memory.domainProvider')}
              <select value={config.provider} onChange={(event) => changeProvider(event.target.value as DecisionProvider)} className={inputClass}>
                <option value="jev">TypeSafe JEV · default</option>
                <option value="ollama">Ollama · local</option>
              </select>
            </label>
            <div className="min-w-0">
              <div className="flex items-center justify-between gap-2">
                <span className={labelClass}>{t('memory.domainModel')}</span>
                {config.provider === 'ollama' && (
                  <button
                    type="button"
                    onClick={() => {
                      setBusy('models')
                      setError(null)
                      void loadOllamaModels(config.endpoint).catch((reason) => setError(String(reason))).finally(() => setBusy(null))
                    }}
                    disabled={busy !== null}
                    className="inline-flex items-center gap-1 text-xs font-medium text-[var(--app-accent)] hover:underline disabled:opacity-50"
                  >
                    {busy === 'models' ? <Loader2 size={12} className="animate-spin" /> : <RefreshCw size={11} />}
                    {t('memory.domainLoadModels')}
                  </button>
                )}
              </div>
              <Combobox
                value={config.model}
                options={config.provider === 'ollama' ? models : []}
                onValueChange={model => updateConfig({ model })}
                label={t('memory.domainModel')}
                placeholder={config.provider === 'ollama' ? t('memory.domainOllamaModelPlaceholder') : 'jev-latest'}
                className="mt-1.5"
              />
            </div>
            <label className={labelClass}>{t('memory.domainEndpoint')}
              <input value={config.endpoint} onChange={(event) => updateConfig({ endpoint: event.target.value })} className={`${inputClass} font-mono`} />
            </label>
            <label className={labelClass}>{t('memory.domainTimeout')}
              <input type="number" min={250} max={120000} step={250} value={config.timeout_ms} onChange={(event) => updateConfig({ timeout_ms: Number(event.target.value) })} className={`${inputClass} font-mono`} />
            </label>
            {config.provider === 'jev' && (
              <label className={`${labelClass} md:col-span-2`}>TypeSafe API Key
                <input type="password" value={apiKey} onChange={(event) => setApiKey(event.target.value)} placeholder={config.has_api_key ? t('memory.domainKeyConfigured') : 'TYPESAFE_API_KEY'} autoComplete="off" className={`${inputClass} font-mono`} />
              </label>
            )}
          </div>

          <ModelProxyControl
            value={normalizeModelProxy(config.proxy)}
            onChange={(proxy) => updateConfig({ proxy })}
            disabled={busy !== null}
          />

          <div className="flex flex-wrap items-center gap-2">
            <button type="button" onClick={() => { void run('save') }} disabled={busy !== null} className={primaryBtnClass}>
              {busy === 'save' ? <Loader2 size={13} className="animate-spin" /> : <CheckCircle2 size={13} />}
              {t('common.save')}
            </button>
            <button type="button" onClick={() => { void run('test') }} disabled={busy !== null || !config.enabled || !canDecide} className={secondaryBtnClass}>
              {busy === 'test' ? <Loader2 size={13} className="animate-spin" /> : null}
              {t('memory.domainTest')}
            </button>
          </div>

          {error && <p role="alert" className="whitespace-pre-wrap rounded-md bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300">{error}</p>}
          {notice && <p role="status" className="rounded-md bg-green-500/10 px-3 py-2 text-xs text-green-700 dark:text-green-400">{notice}</p>}
        </div>

        {/* Topics list */}
        <div className="border-t border-[var(--app-stroke)]">
          <div className="flex items-center justify-between gap-3 bg-[var(--app-layer)] px-4 py-2.5">
            <div className="flex items-center gap-2">
              <h4 className="text-xs font-medium text-[var(--app-secondary)]">{t('memory.domainTopics')}</h4>
              <span className="rounded-full border border-[var(--app-stroke)] bg-[var(--app-surface)] px-1.5 py-0.5 font-mono text-[11px] tabular-nums text-[var(--app-secondary)]">
                {domains.length}
              </span>
            </div>
            <button
              type="button"
              onClick={() => setDomainDraft({ ...EMPTY_DOMAIN })}
              disabled={busy !== null}
              className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs font-medium text-[var(--app-accent)] hover:bg-[var(--app-hover)] disabled:opacity-50"
            >
              <Plus size={13} />{t('memory.domainAdd')}
            </button>
          </div>
          <div className="divide-y divide-[var(--app-stroke)]">
            {domains.map((domain) => (
              <div key={domain.id} className="flex items-center gap-3 px-4 py-2.5 text-xs">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-medium text-[var(--app-text)]">{domain.name}</span>
                    <span className="font-mono tabular-nums text-[var(--app-secondary)]">{domain.memory_count}</span>
                    {!domain.enabled && <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 text-[11px] text-[var(--app-secondary)]">{t('memory.ingestOff')}</span>}
                  </div>
                  {domain.description && <p className="mt-0.5 line-clamp-1 text-[var(--app-secondary)]" title={domain.description}>{domain.description}</p>}
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  <button
                    type="button"
                    onClick={() => setDomainDraft({ id: domain.id, name: domain.name, description: domain.description, aliases: domain.aliases.join('，'), enabled: domain.enabled })}
                    disabled={busy !== null}
                    title={t('common.edit')}
                    aria-label={`${t('common.edit')} ${domain.name}`}
                    className="rounded-md p-1.5 text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
                  >
                    <Pencil size={13} />
                  </button>
                  <button
                    type="button"
                    onClick={() => { void deleteDomain(domain) }}
                    disabled={busy !== null}
                    title={t('common.delete')}
                    aria-label={`${t('common.delete')} ${domain.name}`}
                    className="rounded-md p-1.5 text-[var(--app-secondary)] hover:bg-red-500/10 hover:text-red-600 dark:hover:text-red-400"
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              </div>
            ))}
          </div>
          {domainDraft && (
            <div className="space-y-3 border-t border-[var(--app-stroke)] bg-[var(--app-layer)] p-4">
              <div className="grid gap-3 md:grid-cols-2">
                <label className={labelClass}>{t('memory.domainName')}
                  <input autoFocus value={domainDraft.name} onChange={(event) => setDomainDraft({ ...domainDraft, name: event.target.value })} className={inputClass} />
                </label>
                <label className={labelClass}>{t('memory.domainAliases')}
                  <input value={domainDraft.aliases} onChange={(event) => setDomainDraft({ ...domainDraft, aliases: event.target.value })} placeholder={t('memory.domainAliasesPlaceholder')} className={inputClass} />
                </label>
              </div>
              <label className={labelClass}>{t('memory.domainDescription')}
                <textarea rows={2} value={domainDraft.description} onChange={(event) => setDomainDraft({ ...domainDraft, description: event.target.value })} className={inputClass} />
              </label>
              <div className="flex flex-wrap items-center gap-2">
                <label className="mr-2 flex items-center gap-2 text-xs text-[var(--app-text)]">
                  <input type="checkbox" checked={domainDraft.enabled} onChange={(event) => setDomainDraft({ ...domainDraft, enabled: event.target.checked })} className="h-3.5 w-3.5 accent-[var(--app-accent)]" />
                  {t('memory.domainEnabled')}
                </label>
                <button type="button" onClick={() => { void saveDomain() }} disabled={busy !== null || !domainDraft.name.trim()} className={primaryBtnClass}>
                  {busy === 'domain' ? <Loader2 size={12} className="animate-spin" /> : <CheckCircle2 size={12} />}
                  {t('common.save')}
                </button>
                <button type="button" onClick={() => setDomainDraft(null)} disabled={busy !== null} className={secondaryBtnClass}>
                  <X size={12} />{t('common.cancel')}
                </button>
              </div>
            </div>
          )}
          {confirmDialog}
        </div>
      </div>
    </section>
  )
}
