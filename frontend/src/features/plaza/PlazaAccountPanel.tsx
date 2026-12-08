import { useId, useState, type FormEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { useTranslation } from 'react-i18next'
import { Eye, EyeOff, ExternalLink, Hexagon, Loader2, LogOut, UserRound } from 'lucide-react'
import type { HivePlazaAccount } from '../../types/plaza'
import { plazaApi } from './api'
import {
  plazaGhostBtnClass,
  plazaInputClass,
  plazaNoticeErrorClass,
  plazaPrimaryBtnClass,
} from './styles'

function accountInitial(account: HivePlazaAccount) {
  const source = (account.display_name || account.email || '').trim()
  return source ? Array.from(source)[0].toUpperCase() : ''
}

/** 未登录时的登录门禁卡片：需先使用 AI 时刻账号登录后方可使用蜂巢广场。 */
export function PlazaSignInPanel({
  account,
  onAccountChange,
}: {
  account: HivePlazaAccount
  onAccountChange: (account: HivePlazaAccount) => void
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
    <section
      aria-labelledby={`${formId}-title`}
      className="w-full max-w-md overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]"
    >
      <header className="flex items-start gap-3.5 border-b border-[var(--app-stroke)] px-6 py-5">
        <span
          className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg bg-[var(--app-accent-soft)] text-[var(--app-accent)]"
          aria-hidden="true"
        >
          <Hexagon className="h-5 w-5" />
        </span>
        <div className="min-w-0">
          <h2 id={`${formId}-title`} className="text-base font-semibold text-[var(--app-text)]">
            {t('plaza.signInTitle')}
          </h2>
          <p className="mt-1 text-xs leading-5 text-[var(--app-secondary)]">{t('plaza.signInBody')}</p>
        </div>
      </header>

      <div className="px-6 py-5">
        <form className="space-y-4" onSubmit={(event) => { void signIn(event) }} noValidate>
          <label className="block">
            <span className="mb-1.5 block text-xs font-medium text-[var(--app-text)]">{t('plaza.identity')}</span>
            <input
              value={identity}
              onChange={(event) => setIdentity(event.target.value)}
              autoComplete="username"
              maxLength={254}
              disabled={signingIn}
              autoFocus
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
            <span>{t(signingIn ? 'plaza.signingIn' : 'plaza.signIn')}</span>
          </button>
          <p className="text-xs leading-5 text-[var(--app-secondary)]">{t('plaza.passwordNotice')}</p>
        </form>

        <div className="mt-5 space-y-2 border-t border-[var(--app-stroke)] pt-4 text-xs">
          <p className="flex flex-wrap items-center gap-x-2 text-[var(--app-secondary)]">
            <span>{t('plaza.noAccount')}</span>
            <button
              type="button"
              onClick={() => { void openRegister() }}
              className="inline-flex items-center gap-1 font-medium text-[var(--app-accent)] underline-offset-2 hover:underline"
            >
              <span>{t('plaza.register')}</span>
              <ExternalLink className="h-3 w-3" aria-hidden="true" />
            </button>
          </p>
          {registerNotice && (
            <p role="status" className="break-all text-xs text-[var(--app-secondary)]">{registerNotice}</p>
          )}
          <p className="leading-5 text-[var(--app-secondary)]">{t('plaza.wechatHint')}</p>
        </div>
      </div>
    </section>
  )
}

/** 已登录时显示在页头的账号栏。 */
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
  const [signingOut, setSigningOut] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const initial = accountInitial(account)
  const displayName = account.display_name || account.email
  const subtitle = verifying
    ? t('plaza.verifying')
    : (account.email && account.email !== displayName ? account.email : t('plaza.signedInAs'))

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
          <p className="truncate text-xs font-semibold text-[var(--app-text)]" title={displayName ?? undefined}>
            {displayName}
          </p>
          <p className="flex items-center gap-1 truncate text-[11px] text-[var(--app-secondary)]">
            {verifying && <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden="true" />}
            <span className="truncate">{subtitle}</span>
          </p>
        </div>
        <div className="ml-1 flex items-center border-l border-[var(--app-stroke)] pl-2">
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
    </div>
  )
}
