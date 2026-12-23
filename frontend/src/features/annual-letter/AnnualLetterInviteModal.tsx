import { useTranslation } from 'react-i18next'
import { ArrowRight, Mail, Settings2, X } from 'lucide-react'
import logoUrl from '../../assets/logo.png'
import { Modal } from '../../components/Modal'
import { useAnnualLetterStore } from '../../store/annualLetterStore'

export function AnnualLetterInviteModal({
  onOpenLetterPage,
  onOpenLlmSettings,
}: {
  onOpenLetterPage: () => void
  onOpenLlmSettings: () => void
}) {
  const { t, i18n } = useTranslation()
  const inviteOpen = useAnnualLetterStore((s) => s.inviteOpen)
  const overview = useAnnualLetterStore((s) => s.overview)
  const selectedYear = useAnnualLetterStore((s) => s.selectedYear)
  const providers = useAnnualLetterStore((s) => s.providers)
  const selectedProviderId = useAnnualLetterStore((s) => s.selectedProviderId)
  const generating = useAnnualLetterStore((s) => s.generating)
  const setSelectedProviderId = useAnnualLetterStore((s) => s.setSelectedProviderId)
  const dismissInvite = useAnnualLetterStore((s) => s.dismissInvite)
  const startGeneration = useAnnualLetterStore((s) => s.startGeneration)

  if (!inviteOpen) return null

  const year = overview?.selected_year ?? selectedYear
  const activeDays = overview?.active_days_count ?? 0
  const hasProvider = providers.length > 0

  const handleOpen = async () => {
    const lang = i18n.language.toLowerCase().startsWith('zh') ? 'zh' : 'en'
    const started = await startGeneration(year, lang, selectedProviderId || undefined)
    if (started) {
      onOpenLetterPage()
    }
  }

  const handleConfigure = () => {
    dismissInvite(year)
    onOpenLlmSettings()
  }

  return (
    <Modal
      labelledBy="annual-letter-invite-title"
      dismissOnBackdrop
      onClose={() => dismissInvite(year)}
    >
      <div className="letter-envelope-card relative w-full max-w-[440px] p-7 text-center">
        <button
          type="button"
          onClick={() => dismissInvite(year)}
          aria-label={t('common.close')}
          className="absolute right-4 top-4 z-10 inline-flex h-7 w-7 items-center justify-center rounded-full text-[var(--letter-ink-muted)] hover:bg-[var(--letter-quote-bg)] hover:text-[var(--letter-ink)]"
        >
          <X size={15} />
        </button>

        <div className="relative z-10 flex flex-col items-center space-y-4">
          <div className="letter-medallion">
            <img src={logoUrl} alt="HiveDock" className="h-9 w-9 object-contain" />
          </div>

          <div className="space-y-2">
            <h2
              id="annual-letter-invite-title"
              className="letter-title text-xl"
            >
              {t('memory.letter.inviteTitle', { year })}
            </h2>
            <p className="mx-auto max-w-[340px] text-sm leading-6" style={{ color: 'var(--letter-ink-muted)' }}>
              {activeDays > 0
                ? t('memory.letter.inviteBodyWithDays', { days: activeDays })
                : t('memory.letter.inviteBody', { year })}
            </p>
          </div>

          {providers.length > 1 && (
            <label className="flex w-full max-w-[280px] items-center justify-between gap-2 rounded-lg border px-3 py-1.5 text-xs" style={{ borderColor: 'var(--letter-paper-edge)', background: 'var(--letter-paper)' }}>
              <span className="shrink-0" style={{ color: 'var(--letter-ink-muted)' }}>
                {t('memory.letter.modelLabel')}
              </span>
              <select
                value={selectedProviderId}
                onChange={(e) => setSelectedProviderId(e.target.value)}
                className="min-w-0 flex-1 bg-transparent text-right font-medium outline-none"
                style={{ color: 'var(--letter-ink)' }}
              >
                {providers.map((p) => (
                  <option key={p.id} value={p.id} className="bg-[var(--app-surface)] text-[var(--app-text)]">
                    {p.name} · {p.model}
                  </option>
                ))}
              </select>
            </label>
          )}

          <div className="flex w-full flex-col gap-2 pt-2">
            {hasProvider ? (
              <button
                type="button"
                data-autofocus
                disabled={generating}
                onClick={() => void handleOpen()}
                className="inline-flex w-full items-center justify-center gap-2 rounded-lg px-4 py-2.5 text-sm font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-50"
                style={{ backgroundColor: 'var(--letter-seal)' }}
              >
                <Mail size={15} />
                {t('memory.letter.inviteAccept', { year })}
                <ArrowRight size={14} />
              </button>
            ) : (
              <button
                type="button"
                data-autofocus
                onClick={handleConfigure}
                className="inline-flex w-full items-center justify-center gap-2 rounded-lg px-4 py-2.5 text-sm font-semibold text-white transition-opacity hover:opacity-90"
                style={{ backgroundColor: 'var(--letter-seal)' }}
              >
                <Settings2 size={15} />
                {t('memory.letter.openModelSettings')}
              </button>
            )}
            <button
              type="button"
              onClick={() => dismissInvite(year)}
              className="w-full rounded-lg px-4 py-2 text-xs font-medium transition-colors hover:bg-[var(--letter-quote-bg)]"
              style={{ color: 'var(--letter-ink-muted)' }}
            >
              {t('memory.letter.inviteLater')}
            </button>
          </div>

          <p className="text-[11px]" style={{ color: 'var(--letter-ink-muted)' }}>
            {t('memory.letter.inviteFootnote')}
          </p>
        </div>
      </div>
    </Modal>
  )
}
