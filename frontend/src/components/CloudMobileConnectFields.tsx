import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { useTranslation } from 'react-i18next'
import { Check, Copy, Eye, EyeOff, Loader2, Settings2 } from 'lucide-react'
import { copyText } from '../lib/cloudVaultUi'
import type { CloudMobileCredentials } from '../types/cloudVault'

const MASK = '••••••••••••••••'

interface FieldSpec {
  key: 'mcp' | 'client_id' | 'client_secret' | 'pat' | 'rest'
  label: string
  value: string | null
  primary?: boolean
}

export function CloudMobileConnectFields({
  refreshKey,
  fallbackMcpUrl,
  fallbackContextUrl,
  zeroKnowledge = false,
  onOpenSettings,
  onCopyFailed,
  showPromptPreview = false,
}: {
  refreshKey?: string
  fallbackMcpUrl?: string | null
  fallbackContextUrl?: string | null
  zeroKnowledge?: boolean
  onOpenSettings?: () => void
  onCopyFailed?: () => void
  showPromptPreview?: boolean
}) {
  const { t } = useTranslation()
  const [creds, setCreds] = useState<CloudMobileCredentials | null>(null)
  const [loading, setLoading] = useState(true)
  const [revealed, setRevealed] = useState<Record<string, boolean>>({})
  const [copiedKey, setCopiedKey] = useState<string | null>(null)

  useEffect(() => {
    let cancelled = false
    invoke<CloudMobileCredentials>('cloud_vault_get_mobile_credentials')
      .then((res) => {
        if (!cancelled) {
          setCreds(res)
          setLoading(false)
        }
      })
      .catch(() => {
        if (!cancelled) {
          setCreds(null)
          setLoading(false)
        }
      })
    return () => {
      cancelled = true
    }
  }, [refreshKey])

  const fields: FieldSpec[] = [
    {
      key: 'mcp',
      label: t('memory.cloudCard.mcpServerUrl'),
      value: creds?.mcp_url ?? fallbackMcpUrl ?? null,
      primary: true,
    },
    {
      key: 'client_id',
      label: t('memory.cloudCard.oauthClientId'),
      value: creds?.oauth_client_id ?? null,
      primary: true,
    },
    {
      key: 'client_secret',
      label: t('memory.cloudCard.oauthClientSecret'),
      value: creds?.oauth_client_secret ?? null,
      primary: true,
    },
    {
      key: 'pat',
      label: t('memory.cloudCard.patToken'),
      value: creds?.pat ?? null,
      primary: true,
    },
    {
      key: 'rest',
      label: t('memory.cloudCard.restEndpoint'),
      value: creds?.rest_context_url ?? fallbackContextUrl ?? null,
    },
  ]

  const populatedKeys = fields.filter((f) => Boolean(f.value)).map((f) => f.key)
  const allRevealed = populatedKeys.length > 0 && populatedKeys.every((k) => revealed[k])
  const systemPrompt = t('memory.injection.cloudMcp.systemPromptText')

  const toggleField = (key: string) => {
    setRevealed((prev) => ({ ...prev, [key]: !prev[key] }))
  }

  const toggleAll = () => {
    if (allRevealed) {
      setRevealed({})
      return
    }
    const next: Record<string, boolean> = {}
    for (const key of populatedKeys) {
      next[key] = true
    }
    setRevealed(next)
  }

  const handleCopy = async (key: string, value: string) => {
    const ok = await copyText(value)
    if (!ok) {
      onCopyFailed?.()
      return
    }
    setCopiedKey(key)
    window.setTimeout(() => setCopiedKey((curr) => (curr === key ? null : curr)), 2000)
  }

  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="inline-flex items-center gap-1.5 text-[11px] text-[var(--app-secondary)]">
          {loading && <Loader2 size={11} className="animate-spin motion-reduce:animate-none" />}
          {t('memory.cloudCard.mobileMaskHint')}
        </span>
        {populatedKeys.length > 0 && (
          <button
            type="button"
            onClick={toggleAll}
            className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
          >
            {allRevealed ? <EyeOff size={11} /> : <Eye size={11} />}
            {allRevealed ? t('memory.cloudCard.hideAll') : t('memory.cloudCard.revealAll')}
          </button>
        )}
      </div>

      <div className="space-y-1.5">
        {fields.map((field) => {
          const hasValue = Boolean(field.value)
          const isShown = hasValue && Boolean(revealed[field.key])
          return (
            <div key={field.key} className="flex flex-wrap items-center gap-2">
              <span className="min-w-44 text-[11px] font-medium text-[var(--app-secondary)]">
                {field.label}
              </span>
              {hasValue && field.value ? (
                <>
                  {isShown ? (
                    <code
                      className="min-w-0 flex-1 select-all break-all rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 font-mono text-[11px] text-[var(--app-text)]"
                      title={field.value}
                    >
                      {field.value}
                    </code>
                  ) : (
                    <button
                      type="button"
                      onClick={() => toggleField(field.key)}
                      title={t('memory.cloudCard.revealField')}
                      aria-label={`${field.label}: ${t('memory.cloudCard.revealField')}`}
                      className="min-w-0 flex-1 truncate rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-left font-mono text-[11px] tracking-widest text-[var(--app-secondary)] transition hover:border-[var(--app-accent)] hover:text-[var(--app-text)]"
                    >
                      {MASK}
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => toggleField(field.key)}
                    title={isShown ? t('memory.cloudCard.hideField') : t('memory.cloudCard.revealField')}
                    aria-label={isShown ? `${field.label}: ${t('memory.cloudCard.hideField')}` : `${field.label}: ${t('memory.cloudCard.revealField')}`}
                    aria-pressed={isShown}
                    className="inline-flex shrink-0 items-center justify-center rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-1 text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
                  >
                    {isShown ? <EyeOff size={12} /> : <Eye size={12} />}
                  </button>
                  <button
                    type="button"
                    onClick={() => { void handleCopy(field.key, field.value ?? '') }}
                    className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                  >
                    {copiedKey === field.key ? <Check size={11} className="text-emerald-600" /> : <Copy size={11} />}
                    {copiedKey === field.key ? t('common.copied') : t('common.copy')}
                  </button>
                </>
              ) : (
                <div className="flex min-w-0 flex-1 items-center gap-2 rounded border border-dashed border-[var(--app-stroke)] bg-[var(--app-surface)]/50 px-2 py-1">
                  <span className="text-[11px] text-[var(--app-secondary)]">
                    {loading ? '…' : t('memory.cloudCard.fieldUnset')}
                  </span>
                  {!loading && onOpenSettings && (
                    <button
                      type="button"
                      onClick={onOpenSettings}
                      className="ml-auto inline-flex shrink-0 items-center gap-1 text-[11px] font-medium text-[var(--app-accent)] hover:underline"
                    >
                      <Settings2 size={11} />
                      {t('memory.cloudCard.goConfigure')}
                    </button>
                  )}
                </div>
              )}
            </div>
          )
        })}
      </div>

      {showPromptPreview ? (
        <>
          <div className="flex flex-wrap items-start gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2">
            <span className="min-w-44 pt-0.5 text-[11px] font-medium text-[var(--app-text)]">
              {t('memory.injection.cloudMcp.systemPrompt')}
            </span>
            <p className="min-w-0 flex-1 text-[11px] leading-5 text-[var(--app-secondary)]">{systemPrompt}</p>
            <button
              type="button"
              onClick={() => { void handleCopy('prompt', systemPrompt) }}
              className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
            >
              {copiedKey === 'prompt' ? <Check size={12} className="text-emerald-600" /> : <Copy size={12} />}
              {copiedKey === 'prompt' ? t('common.copied') : t('common.copy')}
            </button>
          </div>
          <p className="text-[11px] text-[var(--app-secondary)]">
            {zeroKnowledge ? t('memory.cloudCard.mobileZeroKnowledgeHint') : t('memory.cloudCard.mobileAuthHint')}
          </p>
        </>
      ) : (
        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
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
      )}
    </div>
  )
}
