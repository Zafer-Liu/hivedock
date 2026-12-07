import { useCallback, useEffect, useId, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { useTranslation } from 'react-i18next'
import { Loader2 } from 'lucide-react'

type ProxyMode = 'direct' | 'system' | 'custom'
type ProxyConfig = { mode: ProxyMode; url: string; bypass: string }
type ProxySettingsView = ProxyConfig & { system_proxy: string | null }
type ProxyTestResult = { exit_ip: string | null; latency_ms: number }
type Operation = 'test' | 'save'
type Feedback = 'saved' | 'testConnect' | 'testTimeout' | 'actionFailed'

const MODES = ['direct', 'system', 'custom'] as const
/** 后端对自定义地址返回的稳定错误码；其余错误按原文展示。 */
const URL_ERRORS = ['proxy_url_required', 'proxy_url_invalid', 'proxy_url_scheme', 'proxy_url_credentials'] as const

const inputClass = 'w-full min-w-0 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-2 text-sm text-[var(--app-text)] focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'
const secondaryClass = 'rounded-md border border-[var(--app-stroke)] px-3 py-1.5 text-xs font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)] focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'
const primaryClass = 'inline-flex items-center gap-1.5 rounded-md bg-[var(--app-accent)] px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'
const labelClass = 'text-xs font-medium text-[var(--app-secondary)]'
const hintClass = 'text-xs leading-5 text-[var(--app-secondary)]'
const errorClass = 'text-xs leading-5 text-red-600 dark:text-red-400'

export function ProxySettings() {
  const { t } = useTranslation()
  const id = useId()
  const [saved, setSaved] = useState<ProxySettingsView | null>(null)
  const [draft, setDraft] = useState<ProxyConfig | null>(null)
  const [loading, setLoading] = useState(true)
  const [loadFailed, setLoadFailed] = useState(false)
  const [operation, setOperation] = useState<Operation | null>(null)
  const [feedback, setFeedback] = useState<Feedback | null>(null)
  /** 未识别的后端错误原文，随 actionFailed 一起展示。 */
  const [detail, setDetail] = useState<string | null>(null)
  const [urlError, setUrlError] = useState<string | null>(null)
  const [result, setResult] = useState<ProxyTestResult | null>(null)
  const alive = useRef(false)
  const busy = useRef(false)
  const revision = useRef(0)
  const loadSequence = useRef(0)

  const load = useCallback(async () => {
    const sequence = ++loadSequence.current
    setLoading(true)
    setLoadFailed(false)
    try {
      const view = await invoke<ProxySettingsView>('network_proxy_get')
      if (!alive.current || sequence !== loadSequence.current) return
      setSaved(view)
      setDraft({ mode: view.mode, url: view.url, bypass: view.bypass })
    } catch {
      if (alive.current && sequence === loadSequence.current) setLoadFailed(true)
    } finally {
      if (alive.current && sequence === loadSequence.current) setLoading(false)
    }
  }, [])

  useEffect(() => {
    alive.current = true
    void load()
    return () => {
      alive.current = false
      loadSequence.current += 1
      revision.current += 1
    }
  }, [load])

  function edit(patch: Partial<ProxyConfig>) {
    revision.current += 1
    setDraft(current => (current ? { ...current, ...patch } : current))
    setResult(null)
    setFeedback(null)
    setDetail(null)
    setUrlError(null)
  }

  async function run(kind: Operation) {
    if (busy.current || !draft || !saved) return
    // 非自定义方式沿用已保存的地址与绕过列表，切回自定义时无需重填。
    const custom = draft.mode === 'custom'
    const config: ProxyConfig = {
      mode: draft.mode,
      url: custom ? draft.url : saved.url,
      bypass: custom ? draft.bypass : saved.bypass,
    }
    busy.current = true
    const version = revision.current
    setOperation(kind)
    setFeedback(null)
    setDetail(null)
    setUrlError(null)
    setResult(null)
    try {
      if (kind === 'test') {
        // 测试的是当前输入，不必先保存。
        const tested = await invoke<ProxyTestResult>('network_proxy_test', { config })
        if (alive.current && version === revision.current) setResult(tested)
      } else {
        const stored = await invoke<ProxySettingsView>('network_proxy_set', { config })
        if (alive.current && version === revision.current) {
          setSaved(stored)
          setDraft({ mode: stored.mode, url: stored.url, bypass: stored.bypass })
          setFeedback('saved')
        }
      }
    } catch (error) {
      // 结果已被后续编辑作废。
      if (!alive.current || version !== revision.current) return
      const message = String(error)
      const urlCode = URL_ERRORS.find(code => code === message)
      if (urlCode) setUrlError(urlCode)
      else if (message === 'proxy_test_connect') setFeedback('testConnect')
      else if (message === 'proxy_test_timeout') setFeedback('testTimeout')
      else {
        setFeedback('actionFailed')
        setDetail(message)
      }
    } finally {
      busy.current = false
      if (alive.current) setOperation(null)
    }
  }

  if (loading) return <p role="status" className="flex items-center gap-2 text-xs text-[var(--app-secondary)]"><Loader2 size={14} className="animate-spin" aria-hidden="true" />{t('common.loading')}</p>
  if (loadFailed || !draft || !saved) return <div role="alert" className="space-y-2 text-xs text-red-600 dark:text-red-400"><p>{t('settings.networkProxy.loadFailed')}</p><button type="button" onClick={() => { void load() }} className={secondaryClass}>{t('recovery.retry')}</button></div>

  const custom = draft.mode === 'custom'
  const dirty = draft.mode !== saved.mode || draft.url !== saved.url || draft.bypass !== saved.bypass
  const working = operation !== null

  return <div className="space-y-4">
    <fieldset disabled={working} className="min-w-0 space-y-4">
      {/* Mode segmented control built on real radios: arrow keys, labels and
          screen-reader semantics come for free. */}
      <div role="radiogroup" aria-labelledby={`${id}-mode-label`} className="min-w-0">
        <p id={`${id}-mode-label`} className={labelClass}>{t('settings.networkProxy.modeLabel')}</p>
        <div className="mt-1.5 inline-flex max-w-full flex-wrap rounded-md bg-[var(--app-layer)] p-0.5">
          {MODES.map(mode => {
            const active = draft.mode === mode
            return <label key={mode} className="relative block cursor-pointer">
              <input
                type="radio"
                name={`${id}-mode`}
                value={mode}
                checked={active}
                onChange={() => { edit({ mode }) }}
                className="peer sr-only"
              />
              <span className={`block rounded px-3 py-1.5 text-xs font-medium peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-[var(--app-focus)] ${active ? 'bg-[var(--app-surface)] text-[var(--app-text)] shadow-sm' : 'text-[var(--app-secondary)] hover:text-[var(--app-text)]'}`}>
                {t(`settings.networkProxy.mode.${mode}`)}
              </span>
            </label>
          })}
        </div>
      </div>
      <div className="rounded-md bg-[var(--app-layer)] px-3 py-2">
        <p className={hintClass}>{t(`settings.networkProxy.modeHint.${draft.mode}`)}</p>
        {draft.mode === 'system' && saved.system_proxy && (
          <p className={`${hintClass} mt-1 break-all font-mono`}>{t('settings.networkProxy.systemDetected', { server: saved.system_proxy })}</p>
        )}
      </div>

      {custom && <>
        <div className="min-w-0 space-y-1.5">
          <label htmlFor={`${id}-url`} className={labelClass}>{t('settings.networkProxy.url')}</label>
          <input
            id={`${id}-url`}
            type="text"
            value={draft.url}
            onChange={event => { edit({ url: event.target.value }) }}
            placeholder={t('settings.networkProxy.urlPlaceholder')}
            spellCheck={false}
            autoComplete="off"
            aria-invalid={Boolean(urlError)}
            aria-describedby={urlError ? `${id}-url-error ${id}-url-hint` : `${id}-url-hint`}
            className={inputClass}
          />
          {urlError && <p id={`${id}-url-error`} className={errorClass}>{t(`settings.networkProxy.errors.${urlError}`)}</p>}
          <p id={`${id}-url-hint`} className={hintClass}>{t('settings.networkProxy.urlHint')}</p>
        </div>
        <div className="min-w-0 space-y-1.5">
          <label htmlFor={`${id}-bypass`} className={labelClass}>{t('settings.networkProxy.bypass')}</label>
          <input
            id={`${id}-bypass`}
            type="text"
            value={draft.bypass}
            onChange={event => { edit({ bypass: event.target.value }) }}
            placeholder={t('settings.networkProxy.bypassPlaceholder')}
            spellCheck={false}
            autoComplete="off"
            aria-describedby={`${id}-bypass-hint`}
            className={inputClass}
          />
          <p id={`${id}-bypass-hint`} className={hintClass}>{t('settings.networkProxy.bypassHint')}</p>
        </div>
      </>}
    </fieldset>

    {/* Single action row + single status line. */}
    <div className="flex flex-wrap items-center gap-2">
      <button type="button" disabled={working} onClick={() => { void run('test') }} className={secondaryClass}>
        {operation === 'test' && <Loader2 size={14} className="mr-1 inline animate-spin" aria-hidden="true" />}
        {operation === 'test' ? t('settings.networkProxy.testing') : t('settings.networkProxy.test')}
      </button>
      <button type="button" disabled={working || !dirty} onClick={() => { void run('save') }} className={primaryClass}>
        {operation === 'save' && <Loader2 size={14} className="animate-spin" aria-hidden="true" />}
        {operation === 'save' ? t('settings.networkProxy.saving') : t('settings.networkProxy.save')}
      </button>
      <span role="status" className="text-xs text-[var(--app-secondary)]">
        {dirty ? t('settings.networkProxy.unsaved') : feedback === 'saved' ? t('settings.networkProxy.saved') : ''}
      </span>
    </div>
    <div aria-live="polite" className="space-y-1">
      {result && (
        <p role="status" className="break-words text-xs leading-5 text-green-700 dark:text-green-400">
          {result.exit_ip
            ? t('settings.networkProxy.testOk', { ip: result.exit_ip, ms: result.latency_ms })
            : t('settings.networkProxy.testOkNoIp', { ms: result.latency_ms })}
        </p>
      )}
      {feedback === 'testConnect' && <p role="alert" className={errorClass}>{t('settings.networkProxy.testConnect')}</p>}
      {feedback === 'testTimeout' && <p role="alert" className={errorClass}>{t('settings.networkProxy.testTimeout')}</p>}
      {feedback === 'actionFailed' && <p role="alert" className="break-words text-xs leading-5 text-red-600 dark:text-red-400">{t('settings.networkProxy.actionFailed', { error: detail })}</p>}
    </div>
    <p className={hintClass}>{t('settings.networkProxy.scopeHint')}</p>
  </div>
}
