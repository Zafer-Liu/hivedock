import { useCallback, useEffect, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { invoke } from '@tauri-apps/api/core'
import { Plus, Trash2, CheckCircle, XCircle, Loader2, Eye, EyeOff, AlertCircle, Brain, ExternalLink, ChevronDown, Server, RefreshCw } from 'lucide-react'
import { Combobox } from '../components/Combobox'
import { DomainRoutingSettings } from '../features/memory/DomainRoutingSettings'
import {
  EMPTY_MODEL_PROXY,
  ModelProxyControl,
  isModelProxyEqual,
  normalizeModelProxy,
  type ModelProxyConfig,
} from '../features/network/ModelProxyControl'

const SPONSOR_PROVIDER_ID = '88api'
const SPONSOR_CREDITS_URL = 'https://88api.net/sign-up?aff=VNNV'

export interface LlmProvider {
  id: string
  name: string
  base_url: string
  model: string
  api_key: string
  has_api_key: boolean
  key_mask?: string | null
  clear_key?: boolean
  identity?: { provider_id: string; deployment_id: string | null; credential_id: string | null; config_revision: number }
  is_custom: boolean
  enabled: boolean
  context_window?: number
  max_output_tokens?: number
  proxy?: ModelProxyConfig
}

interface MemoryExtractionConfig {
  provider_id: string | null
}

interface OllamaConfig {
  base_url: string
}

interface OllamaModelInfo {
  name: string
  size: number
  parameter_size?: string
  quantization_level?: string
}

interface OllamaTestResult {
  version: string | null
  models: OllamaModelInfo[]
}

const EMPTY_CUSTOM: LlmProvider = {
  id: '', name: '', base_url: '', model: '',
  api_key: '', has_api_key: false, clear_key: false, is_custom: true, enabled: true,
  context_window: 128000, max_output_tokens: 16384, proxy: { ...EMPTY_MODEL_PROXY },
}

const inputClass = 'w-full min-w-0 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-2 text-sm text-[var(--app-text)] placeholder:text-[var(--app-secondary)]/70 focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'
const primaryBtnClass = 'inline-flex items-center gap-1.5 rounded-md bg-[var(--app-accent)] px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'
const secondaryBtnClass = 'inline-flex items-center gap-1.5 rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'
const ghostBtnClass = 'rounded-md px-2.5 py-1.5 text-xs font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'

export function LlmSettings({ embedded = false, onBusyChange, onReadinessChange, includeDecision = true }: {
  embedded?: boolean
  onBusyChange?: (busy: boolean) => void
  onReadinessChange?: (ready: boolean) => void
  includeDecision?: boolean
}) {
  const { t } = useTranslation()
  const [loading, setLoading] = useState(true)
  const [loaded, setLoaded] = useState(false)
  const [ollamaBusy, setOllamaBusy] = useState(false)
  const [ollamaReady, setOllamaReady] = useState(false)
  const [builtinReadiness, setBuiltinReadiness] = useState<Record<string, boolean>>({})
  const [providers, setProviders] = useState<LlmProvider[]>([])
  const [showCustomForm, setShowCustomForm] = useState(false)
  const [editingCustom, setEditingCustom] = useState<LlmProvider | null>(null)
  const [form, setForm] = useState<LlmProvider>({ ...EMPTY_CUSTOM })
  const [testing, setTesting] = useState<string | null>(null)
  const [testResult, setTestResult] = useState<Record<string, { ok: boolean; msg: string }>>({})
  const [saving, setSaving] = useState(false)
  const [errors, setErrors] = useState<Record<string, string>>({})
  const [showKeys, setShowKeys] = useState<Record<string, boolean>>({})
  const [memoryConfig, setMemoryConfig] = useState<MemoryExtractionConfig>({ provider_id: null })
  const [savingMemoryConfig, setSavingMemoryConfig] = useState(false)
  const busy = loading || saving || savingMemoryConfig || testing !== null || ollamaBusy
  const hasErrors = Object.values(errors).some(Boolean)
  const ready = loaded && !hasErrors && !showCustomForm && ollamaReady
    && providers.filter(p => !p.is_custom).every(p => builtinReadiness[p.id] !== false)

  const setError = useCallback((scope: string, message: string) => {
    setErrors(previous => previous[scope] === message ? previous : { ...previous, [scope]: message })
  }, [])

  // Stable callbacks and no-op updates avoid card effect/render feedback loops.
  const onBuiltinReadinessChange = useCallback((id: string, value: boolean) => {
    setBuiltinReadiness(previous => previous[id] === value ? previous : { ...previous, [id]: value })
  }, [])
  const discardBuiltinError = useCallback((id: string) => setError(`provider:${id}`, ''), [setError])

  useEffect(() => {
    onBusyChange?.(busy)
    return () => onBusyChange?.(false)
  }, [busy, onBusyChange])

  useEffect(() => { onReadinessChange?.(ready) }, [ready, onReadinessChange])

  const load = useCallback(async () => {
    setLoading(true)
    try {
      const [list, config] = await Promise.all([
        invoke<LlmProvider[]>('list_llm_providers'),
        invoke<MemoryExtractionConfig>('memory_extraction_config_get'),
      ])
      setProviders(list)
      setMemoryConfig(config)
      setLoaded(true)
      setError('load', '')
    } catch (e) {
      setError('load', String(e))
      throw e
    } finally {
      setLoading(false)
    }
  }, [setError])

  useEffect(() => { void load().catch(() => { /* load already reports the error */ }) }, [load])

  async function refresh() {
    try {
      await load()
      // Explicitly reconcile failed operations with storage, retaining all drafts.
      setErrors({})
    } catch { /* load already reports the error */ }
  }

  async function saveBuiltin(p: LlmProvider): Promise<boolean> {
    setSaving(true)
    try {
      await invoke('save_llm_provider', { provider: p })
      await load()
      setError(`provider:${p.id}`, '')
      setTestResult(previous => { const next = { ...previous }; delete next[p.id]; return next })
      return true
    } catch (e) {
      setError(`provider:${p.id}`, String(e))
      return false
    } finally {
      setSaving(false)
    }
  }

  async function testProvider(p: LlmProvider) {
    setTesting(p.id)
    try {
      const msg = await invoke<string>('test_llm_provider', { provider: p })
      setTestResult(r => ({ ...r, [p.id]: { ok: true, msg } }))
    } catch (e) {
      setTestResult(r => ({ ...r, [p.id]: { ok: false, msg: String(e) } }))
    } finally {
      setTesting(null)
    }
  }

  async function saveCustom() {
    if (!form.name.trim()) { setError('custom', t('llm.nameRequired')); return }
    if (!form.base_url.trim()) { setError('custom', t('llm.baseUrlRequired')); return }
    if (!form.model.trim()) { setError('custom', t('llm.modelRequired')); return }
    if (!form.api_key.trim() && !form.has_api_key && !form.clear_key) { setError('custom', t('llm.apiKeyRequired')); return }

    const id = editingCustom?.id || form.id || `custom_${form.name.toLowerCase().replace(/\s+/g, '_')}_${Date.now()}`
    // Retain the id if the write succeeds but the following reload fails.
    setForm(f => ({ ...f, id }))
    setSaving(true)
    try {
      await invoke('save_llm_provider', { provider: { ...form, id, is_custom: true, enabled: form.clear_key ? false : form.enabled } })
      await load()
      setError('custom', '')
      setShowCustomForm(false)
      setEditingCustom(null)
      setForm({ ...EMPTY_CUSTOM })
    } catch (e) {
      setError('custom', String(e))
    } finally {
      setSaving(false)
    }
  }

  async function deleteCustom(id: string) {
    setSaving(true)
    try {
      await invoke('delete_llm_provider', { id })
      if (memoryConfig.provider_id === id) {
        await invoke('memory_extraction_config_set', { config: { provider_id: null } })
      }
      await load()
      setError(`provider:${id}`, '')
    } catch (e) {
      setError(`provider:${id}`, String(e))
    } finally {
      setSaving(false)
    }
  }

  async function saveMemoryConfig(providerId: string) {
    setSavingMemoryConfig(true)
    try {
      const config = { provider_id: providerId || null }
      await invoke('memory_extraction_config_set', { config })
      setMemoryConfig(config)
      setError('memory', '')
    } catch (e) {
      setError('memory', String(e))
    } finally {
      setSavingMemoryConfig(false)
    }
  }

  const builtins = providers.filter(p => !p.is_custom)
  const customs = providers.filter(p => p.is_custom)
  const selectableProviders = providers.filter((provider) => provider.enabled && provider.has_api_key && provider.model.trim())

  return (
    <fieldset disabled={busy} className={embedded ? 'min-w-0 space-y-8' : 'flex h-full min-w-0 flex-col overflow-y-auto bg-[var(--app-canvas)] p-6 space-y-8'}>
      {!embedded && <div>
        <h2 className="text-base font-semibold text-[var(--app-text)]">{t('llm.title')}</h2>
        <p className="mt-0.5 text-xs text-[var(--app-secondary)]">{t('llm.subtitle')}</p>
      </div>}

      {/* Section 1: Memory Extraction Model */}
      <section className="space-y-3">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <Brain size={15} className="shrink-0 text-[var(--app-accent)]" aria-hidden="true" />
              <h3 className="text-sm font-semibold text-[var(--app-text)]">{t('llm.memoryModelTitle')}</h3>
              {savingMemoryConfig && <Loader2 size={14} className="shrink-0 animate-spin text-[var(--app-accent)]" aria-hidden="true" />}
            </div>
            <p className="mt-1 text-xs leading-5 text-[var(--app-secondary)]">{t('llm.memoryModelHint')}</p>
          </div>
          {memoryConfig.provider_id && (
            <span className="shrink-0 rounded-full bg-green-500/12 px-2.5 py-0.5 text-xs font-medium text-green-700 dark:text-green-400">
              {t('llm.memoryModelReady')}
            </span>
          )}
        </div>

        {hasErrors && (
          <div role="alert" className="flex items-center gap-2 rounded-lg border border-red-500/20 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300">
            <AlertCircle className="h-3.5 w-3.5 shrink-0" />
            <div className="min-w-0 flex-1 break-words">
              {Object.entries(errors).filter(([, message]) => message).map(([scope, message]) => <p key={scope}>{message}</p>)}
            </div>
            <button type="button" onClick={() => { void refresh() }} className="shrink-0 font-medium underline">{t('common.refresh')}</button>
          </div>
        )}

        <div className="overflow-hidden rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)]">
          {/* Active extraction model selector */}
          <div className="flex flex-wrap items-center gap-3 p-4">
            <select
              aria-label={t('llm.memoryModelTitle')}
              value={memoryConfig.provider_id ?? ''}
              onChange={(event) => { void saveMemoryConfig(event.target.value) }}
              disabled={savingMemoryConfig}
              className="w-full min-w-0 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-2 text-sm text-[var(--app-text)] focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50 sm:max-w-md"
            >
              <option value="">{t('llm.memoryModelNone')}</option>
              {selectableProviders.map((provider) => (
                <option key={provider.id} value={provider.id}>{provider.name} · {provider.model}</option>
              ))}
            </select>
          </div>

          {/* Configured custom models (flat divided rows, no nested cards) */}
          <div className="border-t border-[var(--app-stroke)]">
            <div className="flex items-center justify-between gap-3 bg-[var(--app-layer)] px-4 py-2.5">
              <div className="flex items-center gap-2">
                <h4 className="text-xs font-medium text-[var(--app-secondary)]">{t('llm.custom')}</h4>
                {customs.length > 0 && (
                  <span className="rounded-full bg-[var(--app-surface)] px-1.5 py-0.5 font-mono text-[11px] tabular-nums text-[var(--app-secondary)] border border-[var(--app-stroke)]">
                    {customs.length}
                  </span>
                )}
              </div>
              <button
                type="button"
                onClick={() => { setForm({ ...EMPTY_CUSTOM }); setEditingCustom(null); setShowCustomForm(true) }}
                disabled={showCustomForm}
                className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs font-medium text-[var(--app-accent)] hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                <Plus className="h-3.5 w-3.5" /> {t('llm.add')}
              </button>
            </div>

            {customs.length > 0 && (
              <div className="divide-y divide-[var(--app-stroke)]">
                {customs.map(p => (
                  <div key={p.id} className="space-y-2 px-4 py-3">
                    <div className="flex items-center justify-between gap-3">
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <p className="truncate text-sm font-medium text-[var(--app-text)]">{p.name}</p>
                          {p.proxy?.mode === 'direct' && (
                            <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 text-[11px] text-[var(--app-secondary)] border border-[var(--app-stroke)]">
                              {t('settings.networkProxy.modelProxy.badgeDirect')}
                            </span>
                          )}
                          {p.proxy?.mode === 'custom' && (
                            <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[11px] text-[var(--app-accent)]" title={p.proxy.url}>
                              {t('settings.networkProxy.modelProxy.badgeCustom')}
                            </span>
                          )}
                        </div>
                        <p className="mt-0.5 truncate font-mono text-xs text-[var(--app-secondary)]">{p.model} · {p.base_url}</p>
                      </div>
                      <div className="flex shrink-0 items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => testProvider(p)}
                          disabled={testing === p.id}
                          className={ghostBtnClass}
                        >
                          {testing === p.id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : t('llm.test')}
                        </button>
                        <button
                          type="button"
                          onClick={() => { setForm({ ...p, proxy: normalizeModelProxy(p.proxy) }); setEditingCustom(p); setShowCustomForm(true) }}
                          disabled={showCustomForm}
                          className={ghostBtnClass}
                        >{t('llm.edit')}</button>
                        <button
                          type="button"
                          onClick={() => deleteCustom(p.id)}
                          disabled={showCustomForm && (editingCustom?.id ?? form.id) === p.id}
                          aria-label={`${t('common.delete')} ${p.name}`}
                          className="rounded-md p-1.5 text-[var(--app-secondary)] hover:bg-red-500/10 hover:text-red-600 disabled:opacity-50 dark:hover:text-red-400"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                        <div className="pl-1">
                          <EnableToggle
                            name={p.name}
                            enabled={p.enabled}
                            onChange={v => saveBuiltin({ ...p, enabled: v })}
                          />
                        </div>
                      </div>
                    </div>
                    {testResult[p.id] && <TestBadge result={testResult[p.id]} />}
                  </div>
                ))}
              </div>
            )}

            {customs.length === 0 && !showCustomForm && (
              <p className="px-4 py-5 text-center text-xs text-[var(--app-secondary)]">{t('llm.noModels')}</p>
            )}

            {/* Inline custom model editor (recessed panel, no nested card border) */}
            {showCustomForm && (
              <div className="space-y-3 border-t border-[var(--app-stroke)] bg-[var(--app-layer)] p-4">
                <h4 className="text-sm font-semibold text-[var(--app-text)]">
                  {editingCustom ? t('llm.editProvider', { name: editingCustom.name }) : t('llm.addCustomModel')}
                </h4>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <Field label={t('llm.displayName')}>
                    {id => <input id={id} value={form.name} onChange={e => setForm(f => ({ ...f, name: e.target.value }))}
                      placeholder={t('llm.displayNamePlaceholder')} className={inputClass} />}
                  </Field>
                  <Field label={t('llm.modelId')}>
                    {id => <input id={id} value={form.model} onChange={e => setForm(f => ({ ...f, model: e.target.value }))}
                      placeholder={t('llm.modelIdPlaceholder')} className={`${inputClass} font-mono`} />}
                  </Field>
                </div>
                <Field label={t('llm.baseUrl')}>
                  {id => <input id={id} value={form.base_url} onChange={e => setForm(f => ({ ...f, base_url: e.target.value }))}
                    placeholder="https://api.deepseek.com" className={`${inputClass} font-mono`} />}
                </Field>
                <Field label={t('llm.apiKey')}>
                  {id => <input id={id} type="password" value={form.api_key} onChange={e => setForm(f => ({ ...f, api_key: e.target.value, clear_key: false }))}
                    placeholder={t(form.has_api_key ? 'llm.keySaved' : 'llm.keyPlaceholder')} autoComplete="off" className={`${inputClass} font-mono`} />}
                </Field>
                {form.has_api_key && (
                  <label className="flex items-center gap-2 text-xs text-[var(--app-secondary)]">
                    <input type="checkbox" checked={form.clear_key ?? false} onChange={event => setForm(previous => ({ ...previous, clear_key: event.target.checked, api_key: '' }))} className="h-3.5 w-3.5 accent-[var(--app-accent)]" />
                    {t('llm.clearKey')}
                  </label>
                )}
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <Field label={t('llm.contextWindow')}>
                    {id => <input id={id} type="number" min={1024} step={1024} value={form.context_window ?? ''}
                      onChange={e => setForm(f => ({ ...f, context_window: e.target.value ? Number(e.target.value) : undefined }))}
                      placeholder="128000" className={`${inputClass} font-mono`} />}
                  </Field>
                  <Field label={t('llm.maxOutputTokens')}>
                    {id => <>
                      <input id={id} type="number" min={256} step={256} value={form.max_output_tokens ?? ''}
                        onChange={e => setForm(f => ({ ...f, max_output_tokens: e.target.value ? Number(e.target.value) : undefined }))}
                        placeholder="8192" className={`${inputClass} font-mono`} />
                      <p className="mt-1 text-xs leading-4 text-[var(--app-secondary)]">{t('llm.maxOutputTokensHint')}</p>
                    </>}
                  </Field>
                </div>
                <ModelProxyControl
                  value={normalizeModelProxy(form.proxy)}
                  onChange={proxy => setForm(f => ({ ...f, proxy }))}
                />
                <div className="flex flex-wrap items-center gap-2 pt-1">
                  <button type="button" onClick={saveCustom} disabled={saving} className={primaryBtnClass}>
                    {saving && <Loader2 className="h-3.5 w-3.5 animate-spin" />} {t('llm.save')}
                  </button>
                  <button type="button" onClick={() => { testProvider({ ...form, id: editingCustom?.id ?? 'temp' }) }} disabled={testing !== null} className={secondaryBtnClass}>
                    {t('llm.testConnection')}
                  </button>
                  <button type="button" onClick={() => { setShowCustomForm(false); setEditingCustom(null); setForm({ ...EMPTY_CUSTOM }); setError('custom', '') }} className={ghostBtnClass}>
                    {t('llm.cancel')}
                  </button>
                </div>
              </div>
            )}
          </div>

          {/* Collapsible quick-connect sources: Local Ollama & Built-in Sponsor */}
          <div className="divide-y divide-[var(--app-stroke)] border-t border-[var(--app-stroke)]">
            <OllamaPanel providers={providers} onChanged={load} onBusyChange={setOllamaBusy} onReadinessChange={setOllamaReady} />
            {builtins.map(p => (
              <BuiltinCard
                key={p.id}
                provider={p}
                showKey={showKeys[p.id] ?? false}
                onToggleKey={() => setShowKeys(s => ({ ...s, [p.id]: !s[p.id] }))}
                testResult={testResult[p.id]}
                testing={testing === p.id}
                onSave={saveBuiltin}
                onTest={testProvider}
                saveFailed={!!errors[`provider:${p.id}`]}
                onDiscard={discardBuiltinError}
                onReadinessChange={onBuiltinReadinessChange}
              />
            ))}
          </div>
        </div>
      </section>

      {includeDecision && (
        <>
          <hr className="border-[var(--app-stroke)]" />
          <DomainRoutingSettings />
        </>
      )}
    </fieldset>
  )
}

function BuiltinCard({ provider, showKey, onToggleKey, testResult, testing, onSave, onTest, saveFailed, onDiscard, onReadinessChange }: {
  provider: LlmProvider
  showKey: boolean
  onToggleKey: () => void
  testResult?: { ok: boolean; msg: string }
  testing: boolean
  onSave: (p: LlmProvider) => Promise<boolean>
  onTest: (p: LlmProvider) => void
  saveFailed: boolean
  onDiscard: (id: string) => void
  onReadinessChange: (id: string, ready: boolean) => void
}) {
  const { t } = useTranslation()
  // Only this card's successful save or explicit cancel drops its draft.
  // Reloading another provider must not replace these inputs.
  const [draft, setDraft] = useState<(Pick<LlmProvider, 'api_key' | 'model'> & { proxy: ModelProxyConfig }) | null>(null)
  const [clearKey, setClearKey] = useState(false)
  const [modelOptions, setModelOptions] = useState<string[]>([])
  const [modelPickerOpen, setModelPickerOpen] = useState(false)
  const [modelQuery, setModelQuery] = useState('')
  const [loadingModels, setLoadingModels] = useState(false)
  const [modelListError, setModelListError] = useState('')
  const isSponsor = provider.id === SPONSOR_PROVIDER_ID
  const [expanded, setExpanded] = useState(!isSponsor)
  const savedProxy = normalizeModelProxy(provider.proxy)
  const key = draft?.api_key ?? provider.api_key
  const model = draft?.model ?? provider.model
  const proxy = draft?.proxy ?? savedProxy
  const hasKey = !!key.trim() || (provider.has_api_key && !clearKey)
  const dirty = key !== provider.api_key || model !== provider.model || clearKey || !isModelProxyEqual(proxy, savedProxy)
  const filteredModels = modelOptions.filter(option => option.toLowerCase().includes(modelQuery.trim().toLowerCase()))

  useEffect(() => {
    onReadinessChange(provider.id, !dirty)
  }, [provider.id, dirty, onReadinessChange])

  async function save() {
    if (await onSave({ ...provider, api_key: key, clear_key: clearKey, model, proxy, enabled: hasKey && !!model.trim() })) { setDraft(null); setClearKey(false) }
  }

  async function fetchModels() {
    setLoadingModels(true)
    setModelListError('')
    try {
      const models = await invoke<string[]>('list_llm_models', {
        baseUrl: provider.base_url,
        apiKey: key,
        providerId: provider.id,
        proxy,
      })
      setModelOptions(models)
      setModelPickerOpen(models.length > 0)
      setModelQuery('')
      // Keep an already selected model intact; select automatically only when
      // the field is blank, which makes a fresh 88API setup one click shorter.
      if (!model.trim() && models[0]) setDraft({ api_key: key, model: models[0], proxy })
    } catch (error) {
      setModelOptions([])
      setModelPickerOpen(false)
      setModelListError(String(error))
    } finally {
      setLoadingModels(false)
    }
  }

  return (
    <div className="px-4 py-3">
      <div className="flex items-center justify-between gap-2">
        {isSponsor ? (
          <button
            type="button"
            aria-expanded={expanded}
            onClick={() => setExpanded(open => !open)}
            className="flex min-w-0 flex-1 items-center gap-2.5 rounded-md text-left focus-visible:outline-2 focus-visible:outline-[var(--app-focus)]"
          >
            <img src="/88api.png" alt="88API" className="h-7 w-7 shrink-0 rounded-md object-cover" />
            <span className="text-sm font-medium text-[var(--app-text)]">{provider.name}</span>
            {provider.enabled && provider.has_api_key && model && (
              <span className="rounded-full bg-green-500/12 px-2 py-0.5 text-xs text-green-700 dark:text-green-400">{t('llm.active')}</span>
            )}
            <ChevronDown className={`h-4 w-4 text-[var(--app-secondary)] transition-transform ${expanded ? 'rotate-180' : ''}`} />
          </button>
        ) : (
          <div className="flex items-center gap-2">
            <span className="text-sm font-medium text-[var(--app-text)]">{provider.name}</span>
            {provider.enabled && provider.has_api_key && model && (
              <span className="rounded-full bg-green-500/12 px-2 py-0.5 text-xs text-green-700 dark:text-green-400">{t('llm.active')}</span>
            )}
          </div>
        )}
        <EnableToggle
          name={provider.name}
          enabled={provider.enabled}
          onChange={v => {
            if (isSponsor && v && (!hasKey || !model.trim())) setExpanded(true)
            void onSave({ ...provider, enabled: v })
          }}
        />
      </div>
      {expanded && <div className="mt-3 space-y-3 border-t border-[var(--app-stroke)] pt-3">
      {isSponsor && (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-md bg-[var(--app-layer)] px-3 py-2 text-xs text-[var(--app-secondary)]">
          <div>
            <p className="text-[var(--app-text)]">{t('llm.sponsorHint')}</p>
            <p className="mt-0.5 font-mono text-xs text-[var(--app-secondary)]">https://api.88api.net/v1</p>
          </div>
          <a href={SPONSOR_CREDITS_URL} target="_blank" rel="noreferrer" className="inline-flex shrink-0 items-center gap-1 font-medium text-[var(--app-accent)] underline underline-offset-2 hover:opacity-80">
            {t('llm.sponsorCredits')} <ExternalLink className="h-3 w-3" />
          </a>
        </div>
      )}

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <Field label={t('llm.model')}>
          {id => <div className="min-w-0">
            <div className="flex gap-1.5">
              <input id={id} value={model} onChange={e => setDraft({ api_key: key, model: e.target.value, proxy })}
                className={`${inputClass} flex-1 font-mono text-xs`} placeholder={isSponsor ? t('llm.sponsorModelPlaceholder') : provider.model} />
              {isSponsor && modelOptions.length > 0 && (
                <button type="button" onClick={() => setModelPickerOpen(open => !open)}
                  aria-label={t('llm.chooseModel')} aria-expanded={modelPickerOpen} aria-controls={`${id}-models`}
                  className="shrink-0 rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 text-[var(--app-secondary)] hover:bg-[var(--app-hover)]">
                  <ChevronDown className="h-3.5 w-3.5" />
                </button>
              )}
              {isSponsor && (
                <button type="button" onClick={() => { void fetchModels() }} disabled={loadingModels || !hasKey}
                  title={t('llm.fetchModels')}
                  className="shrink-0 rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 text-xs font-medium text-[var(--app-accent)] hover:bg-[var(--app-hover)] disabled:cursor-not-allowed disabled:opacity-40">
                  {loadingModels ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : t('llm.fetchModels')}
                </button>
              )}
            </div>
            {isSponsor && modelPickerOpen && modelOptions.length > 0 && (
              <div id={`${id}-models`} className="mt-1 rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] p-1 shadow-sm">
                <input value={modelQuery} onChange={e => setModelQuery(e.target.value)}
                  onKeyDown={e => { if (e.key === 'Escape') setModelPickerOpen(false) }}
                  aria-label={t('llm.searchModels')} placeholder={t('llm.searchModels')}
                  className={`${inputClass} mb-1 font-mono text-xs`} />
                <div className="max-h-48 overflow-y-auto overscroll-contain">
                  {filteredModels.map(option => (
                    <button key={option} type="button" onClick={() => { setDraft({ api_key: key, model: option, proxy }); setModelPickerOpen(false) }}
                      className={`block w-full truncate rounded px-2 py-1.5 text-left font-mono text-xs hover:bg-[var(--app-hover)] ${option === model ? 'text-[var(--app-accent)] font-medium' : 'text-[var(--app-text)]'}`}
                      title={option}>{option}</button>
                  ))}
                  {filteredModels.length === 0 && <p className="px-2 py-1.5 text-xs text-[var(--app-secondary)]">{t('llm.noMatchingModels')}</p>}
                </div>
              </div>
            )}
          </div>}
        </Field>
        <Field label={t('llm.apiKey')}>
          {id => <div className="relative">
            <input
              id={id}
              type={showKey ? 'text' : 'password'}
              value={key}
              onChange={e => { setDraft({ api_key: e.target.value, model, proxy }); setClearKey(false) }}
              placeholder={t(provider.has_api_key ? 'llm.keySaved' : 'llm.keyPlaceholder')}
              autoComplete="off"
              className={`${inputClass} pr-8 font-mono text-xs`}
            />
            <button type="button" onClick={onToggleKey} aria-label={`${t(showKey ? 'agentForm.hide' : 'agentForm.show')} ${t('llm.apiKey')} · ${provider.name}`}
              className="absolute right-2 top-1/2 -translate-y-1/2 text-[var(--app-secondary)] hover:text-[var(--app-text)]">
              {showKey ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
            </button>
          </div>}
        </Field>
      </div>

      {provider.has_api_key && (
        <label className="flex items-center gap-2 text-xs text-[var(--app-secondary)]">
          <input type="checkbox" checked={clearKey} onChange={event => { setClearKey(event.target.checked); setDraft({ api_key: '', model, proxy }) }} className="h-3.5 w-3.5 accent-[var(--app-accent)]" />
          {t('llm.clearKey')}
        </label>
      )}

      <ModelProxyControl
        value={proxy}
        onChange={nextProxy => setDraft({ api_key: key, model, proxy: nextProxy })}
      />

      {isSponsor && (modelListError || modelOptions.length > 0) && (
        <p className={`text-xs leading-4 ${modelListError ? 'text-red-600 dark:text-red-400' : 'text-[var(--app-secondary)]'}`}>
          {modelListError || t('llm.fetchModelsFound', { count: modelOptions.length })}
        </p>
      )}

      {testResult && <TestBadge result={testResult} />}

      <div className="flex flex-wrap items-center gap-2">
        <button type="button" onClick={save} className={primaryBtnClass}>
          {t('llm.save')}
        </button>
        <button type="button" onClick={() => onTest({ ...provider, api_key: key, model, proxy })} disabled={testing || !hasKey || !model.trim()} className={secondaryBtnClass}>
          {testing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null} {t('llm.test')}
        </button>
        {(dirty || saveFailed) && (
          <button type="button" onClick={() => { setDraft(null); setClearKey(false); onDiscard(provider.id) }} className={ghostBtnClass}>
            {t('llm.cancel')}
          </button>
        )}
      </div>
      </div>}
    </div>
  )
}

function OllamaPanel({ providers, onChanged, onBusyChange, onReadinessChange }: {
  providers: LlmProvider[]
  onChanged: () => Promise<void>
  onBusyChange: (busy: boolean) => void
  onReadinessChange: (ready: boolean) => void
}) {
  const { t } = useTranslation()
  const [savedBaseUrl, setSavedBaseUrl] = useState<string | null>(null)
  const [draftBaseUrl, setDraftBaseUrl] = useState<string | null>(null)
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState('')
  const [saveError, setSaveError] = useState('')
  const [addErrors, setAddErrors] = useState<Record<string, string>>({})
  const [saving, setSaving] = useState(false)
  const [testing, setTesting] = useState(false)
  const [loadingModels, setLoadingModels] = useState(false)
  const [adding, setAdding] = useState<string | null>(null)
  const [result, setResult] = useState<{ ok: boolean; msg: string } | null>(null)
  const [report, setReport] = useState<OllamaTestResult | null>(null)
  const [selectedModel, setSelectedModel] = useState('')
  const [expanded, setExpanded] = useState(false)
  const baseUrl = draftBaseUrl ?? savedBaseUrl ?? 'http://localhost:11434'
  const dirty = draftBaseUrl !== null && draftBaseUrl !== savedBaseUrl
  const hasAddErrors = Object.values(addErrors).some(Boolean)
  const ready = savedBaseUrl !== null && !dirty && !loadError && !saveError && !hasAddErrors
  const busy = loading || saving || testing || adding !== null
  const isOpen = expanded || dirty || Boolean(loadError || saveError || hasAddErrors)

  useEffect(() => {
    onBusyChange(busy)
    return () => onBusyChange(false)
  }, [busy, onBusyChange])

  useEffect(() => { onReadinessChange(ready) }, [ready, onReadinessChange])

  const loadModels = useCallback(async (url: string, silent: boolean) => {
    setLoadingModels(true)
    try {
      const res = await invoke<OllamaTestResult>('test_ollama_connection', { baseUrl: url.trim() })
      setReport(res)
      setSelectedModel(current => current.trim() ? current : (res.models[0]?.name ?? ''))
      return res
    } catch (e) {
      if (!silent) {
        setReport(null)
        setResult({ ok: false, msg: String(e) })
      }
      return null
    } finally {
      setLoadingModels(false)
    }
  }, [])

  const loadConfig = useCallback(async () => {
    setLoading(true)
    setReport(null)
    setResult(null)
    try {
      const config = await invoke<OllamaConfig>('ollama_config_get')
      setSavedBaseUrl(config.base_url)
      setLoadError('')
      void loadModels(config.base_url, true)
      return true
    } catch (e) {
      setLoadError(String(e))
      return false
    } finally {
      setLoading(false)
    }
  }, [loadModels])

  useEffect(() => { void loadConfig() }, [loadConfig])

  const normalizedBase = baseUrl.trim().replace(/\/+$/, '')

  async function refresh() {
    const configLoaded = await loadConfig()
    try {
      await onChanged()
      setAddErrors({})
      if (configLoaded) setSaveError('')
    } catch (e) {
      setAddErrors(previous => ({ ...previous, refresh: String(e) }))
    }
  }

  async function saveConfig() {
    setSaving(true)
    try {
      await invoke('ollama_config_set', { config: { base_url: baseUrl.trim() } })
      if (await loadConfig()) {
        setDraftBaseUrl(null)
        setSaveError('')
      }
    } catch (e) {
      setSaveError(String(e))
    } finally {
      setSaving(false)
    }
  }

  async function testConnection() {
    setTesting(true)
    setResult(null)
    try {
      const res = await invoke<OllamaTestResult>('test_ollama_connection', { baseUrl: baseUrl.trim() })
      setReport(res)
      setSelectedModel(current => current.trim() ? current : (res.models[0]?.name ?? ''))
      const version = res.version ? ` · v${res.version}` : ''
      setResult({ ok: true, msg: `${t('llm.ollamaConnected')}${version} · ${t('llm.ollamaModelCount', { count: res.models.length })}` })
    } catch (e) {
      setReport(null)
      setResult({ ok: false, msg: String(e) })
    } finally {
      setTesting(false)
    }
  }

  function matchesModelName(provider: LlmProvider, modelName: string) {
    return provider.is_custom && provider.base_url.trim().replace(/\/+$/, '') === `${normalizedBase}/v1` && provider.model === modelName
  }

  function isAddedName(modelName: string) {
    const trimmed = modelName.trim()
    return !!trimmed && providers.some(p => matchesModelName(p, trimmed))
  }

  async function addModelByName(rawName: string) {
    const modelName = rawName.trim()
    if (!modelName) return
    const scope = JSON.stringify([normalizedBase, modelName])
    setAdding(modelName)
    try {
      // Check storage again on retries: a previous write may have succeeded
      // even if the subsequent reload failed. Keep existing (including old) ids.
      const current = await invoke<LlmProvider[]>('list_llm_providers')
      if (!current.some(p => matchesModelName(p, modelName))) {
        // Ollama ignores Authorization; the key satisfies provider validation.
        const provider: LlmProvider = {
          id: `ollama_${crypto.randomUUID()}`,
          name: `Ollama · ${modelName}`,
          base_url: `${normalizedBase}/v1`,
          model: modelName,
          api_key: 'ollama',
          has_api_key: false,
          is_custom: true,
          enabled: true,
          context_window: 32768,
          max_output_tokens: 8192,
          proxy: { ...EMPTY_MODEL_PROXY },
        }
        await invoke('save_llm_provider', { provider })
      }
      await onChanged()
      setAddErrors(previous => ({ ...previous, [scope]: '' }))
      setResult({ ok: true, msg: `${modelName} — ${t('llm.ollamaAddedHint')}` })
    } catch (e) {
      setAddErrors(previous => ({ ...previous, [scope]: String(e) }))
    } finally {
      setAdding(null)
    }
  }

  const modelOptions = report?.models.map(m => m.name) ?? []
  const selectedInfo = report?.models.find(m => m.name === selectedModel.trim())
  const selectedAlreadyAdded = isAddedName(selectedModel)

  return (
    <div className="px-4 py-3">
      <button
        type="button"
        aria-expanded={isOpen}
        onClick={() => setExpanded(open => !open)}
        className="flex w-full min-w-0 items-center justify-between gap-3 rounded-md text-left focus-visible:outline-2 focus-visible:outline-[var(--app-focus)]"
      >
        <div className="flex min-w-0 items-center gap-2.5">
          <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md border border-[var(--app-stroke)] bg-[var(--app-layer)] text-[var(--app-secondary)]">
            <Server className="h-4 w-4" aria-hidden="true" />
          </span>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-sm font-medium text-[var(--app-text)]">{t('llm.ollamaTitle')}</span>
              <span className="truncate font-mono text-xs text-[var(--app-secondary)]">{baseUrl}</span>
              {report && report.models.length > 0 && (
                <span className="rounded-full border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2 py-0.5 text-[11px] text-[var(--app-secondary)]">
                  {t('llm.ollamaModelCount', { count: report.models.length })}
                </span>
              )}
            </div>
          </div>
        </div>
        <ChevronDown className={`h-4 w-4 shrink-0 text-[var(--app-secondary)] transition-transform ${isOpen ? 'rotate-180' : ''}`} />
      </button>

      {isOpen && (
        <div className="mt-3 space-y-3 border-t border-[var(--app-stroke)] pt-3">
          <p className="text-xs leading-5 text-[var(--app-secondary)]">{t('llm.ollamaHint')}</p>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <Field label={t('llm.ollamaBaseUrl')}>
              {id => (
                <input
                  id={id}
                  value={baseUrl}
                  onChange={e => { setDraftBaseUrl(e.target.value); setResult(null) }}
                  placeholder="http://localhost:11434"
                  disabled={loading}
                  className={`${inputClass} font-mono text-xs`}
                />
              )}
            </Field>
            <div className="min-w-0">
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <span className="text-xs font-medium text-[var(--app-secondary)]">{t('llm.model')}</span>
                <button
                  type="button"
                  onClick={() => { setResult(null); void loadModels(baseUrl, false) }}
                  disabled={loading || loadingModels || testing}
                  className="inline-flex items-center gap-1 text-xs font-medium text-[var(--app-accent)] hover:underline disabled:opacity-50"
                >
                  {loadingModels ? <Loader2 className="h-3 w-3 animate-spin" /> : <RefreshCw className="h-3 w-3" />}
                  {t('memory.domainLoadModels')}
                </button>
              </div>
              <Combobox
                value={selectedModel}
                options={modelOptions}
                onValueChange={setSelectedModel}
                label={t('llm.model')}
                placeholder={t('memory.domainOllamaModelPlaceholder')}
                disabled={loading}
              />
              {selectedInfo && (
                <p className="mt-1 text-xs text-[var(--app-secondary)]">
                  {[selectedInfo.parameter_size, selectedInfo.quantization_level, formatOllamaSize(selectedInfo.size)].filter(Boolean).join(' · ')}
                </p>
              )}
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={() => { void addModelByName(selectedModel) }}
              disabled={loading || adding !== null || !selectedModel.trim() || selectedAlreadyAdded}
              className={primaryBtnClass}
            >
              {adding === selectedModel.trim() && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              {selectedAlreadyAdded ? t('llm.ollamaAdded') : t('llm.ollamaAdd')}
            </button>
            <button type="button" onClick={testConnection} disabled={testing || loading} className={secondaryBtnClass}>
              {testing && <Loader2 className="h-3.5 w-3.5 animate-spin" />} {t('llm.testConnection')}
            </button>
            <button type="button" onClick={saveConfig} disabled={saving || loading || !dirty} className={secondaryBtnClass}>
              {saving && <Loader2 className="h-3.5 w-3.5 animate-spin" />} {t('llm.save')}
            </button>
            {(dirty || saveError) && savedBaseUrl !== null && (
              <button
                type="button"
                onClick={() => { setDraftBaseUrl(null); setSaveError(''); setResult(null) }}
                className={ghostBtnClass}
              >{t('llm.cancel')}</button>
            )}
          </div>

          {(loadError || saveError || hasAddErrors) && (
            <div role="alert" className="space-y-2">
              {loadError && <TestBadge result={{ ok: false, msg: loadError }} />}
              {saveError && <TestBadge result={{ ok: false, msg: saveError }} />}
              {Object.entries(addErrors).filter(([, message]) => message).map(([scope, message]) => <TestBadge key={scope} result={{ ok: false, msg: message }} />)}
              <button type="button" onClick={() => { void refresh() }} className="text-xs font-medium text-[var(--app-accent)] underline">{t('common.refresh')}</button>
            </div>
          )}
          {result && <TestBadge result={result} />}
          {report && report.models.length === 0 && (
            <p className="text-xs text-[var(--app-secondary)]">{t('llm.ollamaNoModels')}</p>
          )}
        </div>
      )}
    </div>
  )
}

function formatOllamaSize(bytes: number): string {
  if (!bytes) return ''
  const gb = bytes / 1e9
  return gb >= 1 ? `${gb.toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`
}

function TestBadge({ result }: { result: { ok: boolean; msg: string } }) {
  return (
    <div className={`flex items-center gap-1.5 rounded-md px-3 py-2 text-xs ${
      result.ok ? 'bg-green-500/10 text-green-700 dark:text-green-400'
                : 'bg-red-500/10 text-red-700 dark:text-red-400'
    }`}>
      {result.ok ? <CheckCircle className="h-3.5 w-3.5 shrink-0" /> : <XCircle className="h-3.5 w-3.5 shrink-0" />}
      <span className="min-w-0 break-words">{result.msg}</span>
    </div>
  )
}

function EnableToggle({ name, enabled, onChange }: { name: string; enabled: boolean; onChange: (v: boolean) => void }) {
  const { t } = useTranslation()
  return (
    <button
      type="button"
      role="switch"
      aria-checked={enabled}
      aria-label={`${name} · ${t('llm.active')}`}
      onClick={() => onChange(!enabled)}
      // overflow-hidden keeps the thumb clipped inside the rounded track
      // throughout the slide animation; left-0.5 pins the resting position
      // so translate-x-4 lands flush with the track's right edge.
      className={`relative h-5 w-9 shrink-0 overflow-hidden rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--app-focus)] ${enabled ? 'bg-[var(--app-accent)]' : 'bg-[var(--app-control-stroke)]'}`}
    >
      <span className={`absolute left-0.5 top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${enabled ? 'translate-x-4' : 'translate-x-0'}`} />
    </button>
  )
}

function Field({ label, children, className }: { label: string; children: (id: string) => React.ReactNode; className?: string }) {
  const id = useId()
  return (
    <div className={className}>
      <label htmlFor={id} className="mb-1.5 block text-xs font-medium text-[var(--app-secondary)]">{label}</label>
      {children(id)}
    </div>
  )
}
