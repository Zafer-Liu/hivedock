import { useId } from 'react'
import { useTranslation } from 'react-i18next'

export type ModelProxyMode = 'global' | 'direct' | 'custom'

export interface ModelProxyConfig {
  mode: ModelProxyMode
  url: string
  username: string
  password: string
  has_password: boolean
  clear_password?: boolean
}

export const EMPTY_MODEL_PROXY: ModelProxyConfig = {
  mode: 'global',
  url: '',
  username: '',
  password: '',
  has_password: false,
  clear_password: false,
}

export const DIRECT_MODEL_PROXY: ModelProxyConfig = {
  ...EMPTY_MODEL_PROXY,
  mode: 'direct',
}

export function normalizeModelProxy(
  proxy?: Partial<ModelProxyConfig> | null,
  defaultMode: ModelProxyMode = 'global',
): ModelProxyConfig {
  const mode: ModelProxyMode =
    proxy?.mode === 'global' || proxy?.mode === 'direct' || proxy?.mode === 'custom'
      ? proxy.mode
      : defaultMode
  return {
    mode,
    url: proxy?.url ?? '',
    username: proxy?.username ?? '',
    password: proxy?.password ?? '',
    has_password: proxy?.has_password === true,
    clear_password: proxy?.clear_password === true,
  }
}

export function isModelProxyEqual(a: ModelProxyConfig, b: ModelProxyConfig): boolean {
  return (
    a.mode === b.mode
    && a.url === b.url
    && a.username === b.username
    && a.password === b.password
    && Boolean(a.clear_password) === Boolean(b.clear_password)
  )
}

export type ModelProxyUrlError =
  | 'proxy_url_required'
  | 'proxy_url_invalid'
  | 'proxy_url_scheme'
  | 'proxy_url_credentials'

export function validateModelProxyUrl(raw: string): ModelProxyUrlError | null {
  const trimmed = raw.trim()
  if (!trimmed) return 'proxy_url_required'
  let parsed: URL
  try {
    parsed = new URL(trimmed.includes('://') ? trimmed : `http://${trimmed}`)
  } catch {
    return 'proxy_url_invalid'
  }
  if (!parsed.hostname) return 'proxy_url_invalid'
  if (parsed.protocol === 'socks4:' || parsed.protocol === 'socks4a:') return 'proxy_url_scheme'
  if (!['http:', 'https:', 'socks5:', 'socks5h:'].includes(parsed.protocol)) return 'proxy_url_invalid'
  if ((parsed.pathname && parsed.pathname !== '/') || parsed.search || parsed.hash) return 'proxy_url_invalid'
  if (parsed.username || parsed.password) return 'proxy_url_credentials'
  return null
}

const MODES: readonly ModelProxyMode[] = ['global', 'direct', 'custom']

const inputClass =
  'w-full min-w-0 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] placeholder:text-[var(--app-secondary)]/70 focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'

export function ModelProxyControl({
  value,
  onChange,
  disabled = false,
  error,
}: {
  value: ModelProxyConfig
  onChange: (next: ModelProxyConfig) => void
  disabled?: boolean
  error?: string | null
}) {
  const { t } = useTranslation()
  const id = useId()
  const custom = value.mode === 'custom'

  function patch(partial: Partial<ModelProxyConfig>) {
    onChange({ ...value, ...partial })
  }

  return (
    <div className="min-w-0 space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        <span id={`${id}-label`} className="shrink-0 text-xs font-medium text-[var(--app-secondary)]">
          {t('settings.networkProxy.modelProxy.label')}
        </span>
        <div
          role="radiogroup"
          aria-labelledby={`${id}-label`}
          className="inline-flex shrink-0 rounded-md bg-[var(--app-layer)] p-0.5 border border-[var(--app-stroke)]"
        >
          {MODES.map((mode) => {
            const active = value.mode === mode
            return (
              <label key={mode} className="relative block cursor-pointer">
                <input
                  type="radio"
                  name={`${id}-mode`}
                  value={mode}
                  checked={active}
                  disabled={disabled}
                  onChange={() => patch({ mode })}
                  className="peer sr-only"
                />
                <span
                  className={`block rounded px-2.5 py-1 text-xs font-medium transition-colors peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-[var(--app-focus)] ${
                    active
                      ? 'bg-[var(--app-surface)] text-[var(--app-text)] shadow-sm'
                      : 'text-[var(--app-secondary)] hover:text-[var(--app-text)]'
                  }`}
                >
                  {t(`settings.networkProxy.modelProxy.mode.${mode}`)}
                </span>
              </label>
            )
          })}
        </div>
        {custom && (
          <input
            id={`${id}-url`}
            type="text"
            value={value.url}
            disabled={disabled}
            onChange={(event) => patch({ url: event.target.value })}
            placeholder={t('settings.networkProxy.modelProxy.urlPlaceholder')}
            aria-label={t('settings.networkProxy.url')}
            aria-invalid={Boolean(error)}
            spellCheck={false}
            autoComplete="off"
            className={`${inputClass} flex-1 basis-48 font-mono`}
          />
        )}
      </div>

      {custom && (
        <div className="space-y-1.5 sm:pl-9">
          <div className="flex flex-wrap items-center gap-2">
            <input
              id={`${id}-username`}
              type="text"
              value={value.username}
              disabled={disabled}
              onChange={(event) => patch({ username: event.target.value })}
              placeholder={t('settings.networkProxy.modelProxy.usernamePlaceholder')}
              aria-label={t('settings.networkProxy.modelProxy.usernamePlaceholder')}
              spellCheck={false}
              autoComplete="off"
              className={`${inputClass} min-w-36 flex-1 sm:max-w-52`}
            />
            <div className="flex min-w-36 flex-1 items-center gap-1.5 sm:max-w-64">
              <input
                id={`${id}-password`}
                type="password"
                value={value.password}
                disabled={disabled || value.clear_password}
                onChange={(event) => patch({ password: event.target.value, clear_password: false })}
                placeholder={
                  value.has_password && !value.clear_password
                    ? t('settings.networkProxy.modelProxy.passwordSavedPlaceholder')
                    : t('settings.networkProxy.modelProxy.passwordPlaceholder')
                }
                aria-label={t('settings.networkProxy.modelProxy.passwordPlaceholder')}
                spellCheck={false}
                autoComplete="new-password"
                className={inputClass}
              />
              {value.has_password && (
                <button
                  type="button"
                  disabled={disabled}
                  onClick={() => patch({ clear_password: !value.clear_password, password: '' })}
                  className="shrink-0 rounded-md border border-[var(--app-stroke)] px-2 py-1.5 text-xs text-[var(--app-secondary)] hover:bg-[var(--app-hover)] disabled:opacity-50"
                >
                  {value.clear_password
                    ? t('settings.networkProxy.modelProxy.passwordClearUndo')
                    : t('settings.networkProxy.modelProxy.passwordClear')}
                </button>
              )}
            </div>
          </div>
          {error && <p className="text-xs text-red-600 dark:text-red-400">{error}</p>}
          <p className="text-xs leading-5 text-[var(--app-secondary)]">
            {t('settings.networkProxy.modelProxy.customHint')}
          </p>
        </div>
      )}
    </div>
  )
}
