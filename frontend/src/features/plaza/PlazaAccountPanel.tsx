import { useId, useState, type FormEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { useTranslation } from 'react-i18next'
import { ChevronDown, Eye, EyeOff, ExternalLink, Loader2, LogOut, Server, UserRound, X } from 'lucide-react'
import { Modal } from '../../components/Modal'
import type { HivePlazaAccount } from '../../types/plaza'
import { plazaApi } from './api'
import {
  plazaGhostBtnClass,
  plazaInputClass,
  plazaNoticeErrorClass,
  plazaPrimaryBtnClass,
  plazaSecondarySmBtnClass,
} from './styles'

function serverHost(url: string) {
  try { return new URL(url).host } catch { return url }
}

function accountInitial(account: HivePlazaAccount) {
  const source = (account.display_name || account.email || '').trim()
  return source ? Array.from(source)[0].toUpperCase() : ''
}

/** 服务器地址：默认 ai-moment.com，修改后退出当前账号。 */
function PlazaServerSettings({
  account,
  onAccountChange,
  defaultOpen = false,
}: {
  account: HivePlazaAccount
  onAccountChange: (account: HivePlazaAccount) => void
  defaultOpen?: boolean
}) {
  const { t } = useTranslation()
  const inputId = useId()
  const [open, setOpen] = useState(defaultOpen || !account.is_default_server)
  const [draft, setDraft] = useState(account.server_url)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function save(url: string | null) {
    setSaving(true)
    setError(null)
    try {
      const next = await plazaApi.setServer(url)
      setDraft(next.server_url)
      onAccountChange(next)
    } catch (cause) {
      setError(t('plaza.serverFailed', { error: String(cause) }))
    } finally {
      setSaving(false)
    }
  }

  return (
    <div className="mt-4 border-t border-[var(--app-stroke)] pt-3.5 text-sm">
      <button
        type="button"
        onClick={() => setOpen((value) => !value)}
        aria-expanded={open}
        className="flex w-full items-center justify-between gap-2 rounded-md py-1 text-left text-xs text-[var(--app-secondary)] transition hover:text-[var(--app-text)]"
      >
        <span className="inline-flex min-w-0 items-center gap-1.5">
          <Server className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span className="truncate">
            {t('plaza.server')}: {serverHost(account.server_url)}
            {account.is_default_server ? ` (${t('plaza.serverDefault')})` : ''}
          </span>
        </span>
        <ChevronDown className={`h-3.5 w-3.5 shrink-0 transition-transform ${open ? 'rotate-180' : ''}`} aria-hidden="true" />
      </button>

      {open && (
        <div className="mt-3 space-y-2.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3">
          <label htmlFor={inputId} className="block text-xs font-medium text-[var(--app-text)]">
            {t('plaza.serverLabel')}
          </label>
          <input
            id={inputId}
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
            spellCheck={false}
            inputMode="url"
            disabled={saving}
            className={plazaInputClass}
          />
          <p className="text-xs leading-5 text-[var(--app-secondary)]">{t('plaza.serverHint')}</p>
          {error && <p role="alert" className="text-xs text-red-700 dark:text-red-300">{error}</p>}
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              onClick={() => { void save(draft) }}
              disabled={saving || draft.trim() === account.server_url}
              className={plazaSecondarySmBtnClass}
            >
              {saving && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              {t('plaza.serverSave')}
            </button>
            {!account.is_default_server && (
              <button
                type="button"
                onClick={() => { void save(null) }}
                disabled={saving}
                className={plazaSecondarySmBtnClass}
              >
                {t('plaza.serverReset')}
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  )
}

/** 登录弹窗：账号密码登录、注册跳转与服务器地址。 */
export function PlazaSignInModal({
  account,
  onAccountChange,
  onClose,
}: {
  account: HivePlazaAccount
  onAccountChange: (account: HivePlazaAccount) => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  const formId = useId()
  const [identity, setIdentity] = useState('')
  const [password, setPassword] = useState('')
  const [showPassword, setShowPassword] = useState(false)
  const [signingIn, setSigningIn] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [registerNotice, setRegisterNotice] = useState<string | null>(null)
  const canSubmit = identity.trim().length > 0 && password.length > 0 && !signingIn

  async function signIn(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!canSubmit) return
    setSigningIn(true)
    setError(null)
    try {
      const next = await plazaApi.login(identity.trim(), password)
      setPassword('')
      onAccountChange(next)
    } catch (cause) {
      setError(t('plaza.signInFailed', { error: String(cause) }))
    } finally {
      setSigningIn(false)
    }
  }

  async function openRegister() {
    setRegisterNotice(null)
    try {
      const action = await invoke<'opened' | 'openManually'>('open_external_url', { url: account.register_url })
      if (action === 'openManually') setRegisterNotice(t('plaza.openManually', { url: account.register_url }))
    } catch (cause) {
      setRegisterNotice(t('plaza.openFailed', { error: String(cause) }))
    }
  }

  return (
    <Modal labelledBy={`${formId}-title`} busy={signingIn} dismissOnBackdrop onClose={onClose}>
      <section
        aria-labelledby={`${formId}-title`}
        className="w-full max-w-md overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] shadow-xl"
      >
        <header className="flex items-start justify-between gap-3 border-b border-[var(--app-stroke)] px-5 py-4">
          <div className="min-w-0">
            <h2 id={`${formId}-title`} className="text-base font-semibold text-[var(--app-text)]">
              {t('plaza.signInTitle')}
            </h2>
            <p className="mt-1 text-xs leading-5 text-[var(--app-secondary)]">{t('plaza.signInBody')}</p>
          </div>
          <button
            type="button"
            onClick={onClose}
            disabled={signingIn}
            aria-label={t('plaza.closeDialog')}
            className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] disabled:opacity-40"
          >
            <X className="h-4 w-4" />
          </button>
        </header>

        <div className="max-h-[75vh] overflow-y-auto px-5 py-4">
          <form className="space-y-4" onSubmit={(event) => { void signIn(event) }} noValidate>
            <label className="block">
              <span className="mb-1.5 block text-xs font-medium text-[var(--app-text)]">{t('plaza.identity')}</span>
              <input
                value={identity}
                onChange={(event) => setIdentity(event.target.value)}
                autoComplete="username"
                maxLength={254}
                disabled={signingIn}
                data-autofocus
                className={plazaInputClass}
              />
            </label>
            <label className="block">
              <span className="mb-1.5 block text-xs font-medium text-[var(--app-text)]">{t('plaza.password')}</span>
              <span className="relative block">
                <input
                  type={showPassword ? 'text' : 'password'}
                  value={password}
                  onChange={(event) => setPassword(event.target.value)}
                  autoComplete="current-password"
                  disabled={signingIn}
                  className={`${plazaInputClass} pr-10`}
                />
                <button
                  type="button"
                  onClick={() => setShowPassword((value) => !value)}
                  aria-label={t(showPassword ? 'plaza.hidePassword' : 'plaza.showPassword')}
                  title={t(showPassword ? 'plaza.hidePassword' : 'plaza.showPassword')}
                  aria-pressed={showPassword}
                  className="absolute inset-y-0 right-0 flex w-9 items-center justify-center rounded-r-md text-[var(--app-secondary)] transition hover:text-[var(--app-text)]"
                >
                  {showPassword ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
                </button>
              </span>
            </label>

            {error && (
              <p role="alert" className={plazaNoticeErrorClass}>
                <span>{error}</span>
              </p>
            )}

            <button type="submit" disabled={!canSubmit} className={`${plazaPrimaryBtnClass} w-full`}>
              {signingIn && <Loader2 className="h-4 w-4 animate-spin" />}
              {t(signingIn ? 'plaza.signingIn' : 'plaza.signIn')}
            </button>
            <p className="text-xs leading-5 text-[var(--app-secondary)]">{t('plaza.passwordNotice')}</p>
          </form>

          <div className="mt-4 space-y-2 border-t border-[var(--app-stroke)] pt-4 text-xs">
            <p className="flex flex-wrap items-center gap-x-2 text-[var(--app-secondary)]">
              <span>{t('plaza.noAccount')}</span>
              <button
                type="button"
                onClick={() => { void openRegister() }}
                className="inline-flex items-center gap-1 font-medium text-[var(--app-accent)] underline-offset-2 hover:underline"
              >
                {t('plaza.register')}
                <ExternalLink className="h-3 w-3" aria-hidden="true" />
              </button>
            </p>
            {registerNotice && (
              <p role="status" className="break-all text-xs text-[var(--app-secondary)]">{registerNotice}</p>
            )}
            <p className="leading-5 text-[var(--app-secondary)]">{t('plaza.wechatHint')}</p>
          </div>

          <PlazaServerSettings account={account} onAccountChange={onAccountChange} />
        </div>
      </section>
    </Modal>
  )
}

/** 已登录时显示在页头的账号栏，支持切换服务器与退出登录。 */
export function PlazaAccountBar({
  account,
  verifying,
  onAccountChange,
}: {
  account: HivePlazaAccount
  verifying: boolean
  onAccountChange: (account: HivePlazaAccount) => void
}) {
  const { t } = useTranslation()
  const serverTitleId = useId()
  const [signingOut, setSigningOut] = useState(false)
  const [serverOpen, setServerOpen] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const initial = accountInitial(account)

  async function signOut() {
    setSigningOut(true)
    setError(null)
    try {
      onAccountChange(await plazaApi.logout())
    } catch (cause) {
      setError(t('plaza.signOutFailed', { error: String(cause) }))
    } finally {
      setSigningOut(false)
    }
  }

  return (
    <div className="flex flex-col items-end gap-1">
      <div className="flex items-center gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5">
        <span
          className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-[var(--app-accent-soft)] text-xs font-semibold text-[var(--app-accent)]"
          aria-hidden="true"
        >
          {initial || <UserRound className="h-3.5 w-3.5" />}
        </span>
        <div className="min-w-0 max-w-[14rem]">
          <p className="truncate text-xs font-semibold text-[var(--app-text)]" title={account.display_name ?? undefined}>
            {account.display_name || account.email}
          </p>
          <p className="flex items-center gap-1 truncate text-[11px] text-[var(--app-secondary)]">
            {verifying && <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />}
            <span className="truncate">
              {verifying ? t('plaza.verifying') : serverHost(account.server_url)}
            </span>
          </p>
        </div>
        <div className="ml-1 flex items-center gap-1 border-l border-[var(--app-stroke)] pl-2">
          <button
            type="button"
            onClick={() => setServerOpen(true)}
            title={t('plaza.serverMenu')}
            aria-label={t('plaza.serverMenu')}
            className={`${plazaGhostBtnClass} !px-1.5`}
          >
            <Server className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onClick={() => { void signOut() }}
            disabled={signingOut}
            className={plazaGhostBtnClass}
          >
            {signingOut ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <LogOut className="h-3.5 w-3.5" />}
            <span>{t(signingOut ? 'plaza.signingOut' : 'plaza.signOut')}</span>
          </button>
        </div>
      </div>
      {error && <p role="alert" className="text-xs text-red-700 dark:text-red-300">{error}</p>}

      {serverOpen && (
        <Modal labelledBy={serverTitleId} dismissOnBackdrop onClose={() => setServerOpen(false)}>
          <div className="w-full max-w-md overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] shadow-xl">
            <header className="flex items-center justify-between gap-3 border-b border-[var(--app-stroke)] px-5 py-3.5">
              <h2 id={serverTitleId} className="text-sm font-semibold text-[var(--app-text)]">
                {t('plaza.serverMenu')}
              </h2>
              <button
                type="button"
                onClick={() => setServerOpen(false)}
                aria-label={t('plaza.closeDialog')}
                className="inline-flex h-7 w-7 items-center justify-center rounded-md text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
              >
                <X className="h-4 w-4" />
              </button>
            </header>
            <div className="px-5 pb-5">
              <PlazaServerSettings
                account={account}
                defaultOpen
                onAccountChange={(next) => {
                  onAccountChange(next)
                  setServerOpen(false)
                }}
              />
            </div>
          </div>
        </Modal>
      )}
    </div>
  )
}
