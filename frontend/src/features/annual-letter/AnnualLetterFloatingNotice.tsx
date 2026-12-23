import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertCircle, BookOpen, ImageDown, X } from 'lucide-react'
import logoUrl from '../../assets/logo.png'
import { useAnnualLetterStore } from '../../store/annualLetterStore'

export function AnnualLetterFloatingNotice({
  onOpenLetterPage,
  isOnLetterPage = false,
}: {
  onOpenLetterPage: () => void
  isOnLetterPage?: boolean
}) {
  const { t } = useTranslation()
  const generating = useAnnualLetterStore((s) => s.generating)
  const progress = useAnnualLetterStore((s) => s.progress)
  const startedAtMs = useAnnualLetterStore((s) => s.startedAtMs)
  const deliveredLetter = useAnnualLetterStore((s) => s.deliveredLetter)
  const deliveryError = useAnnualLetterStore((s) => s.deliveryError)
  const cancelGeneration = useAnnualLetterStore((s) => s.cancelGeneration)
  const openReadingModal = useAnnualLetterStore((s) => s.openReadingModal)
  const openShareModal = useAnnualLetterStore((s) => s.openShareModal)
  const dismissDeliveryToast = useAnnualLetterStore((s) => s.dismissDeliveryToast)

  const [elapsed, setElapsed] = useState(0)

  useEffect(() => {
    if (!generating || !startedAtMs) {
      setElapsed(0)
      return
    }
    const tick = () => setElapsed(Math.max(0, Math.floor((Date.now() - startedAtMs) / 1000)))
    tick()
    const id = window.setInterval(tick, 1000)
    return () => window.clearInterval(id)
  }, [generating, startedAtMs])

  if (isOnLetterPage) return null
  if (!generating && !deliveredLetter && !deliveryError) return null

  const progressText = (() => {
    if (!progress) return t('memory.letter.progressCollecting', { year: new Date().getFullYear() })
    if (progress.phase === 'monthly') {
      return t('memory.letter.progressMonthly', {
        label: progress.period_label ?? t('memory.letter.monthLabel', { month: progress.month ?? 1 }),
        step: progress.current_step,
        total: Math.max(1, progress.total_steps),
      })
    }
    if (progress.phase === 'recalling') return progress.period_label || t('memory.letter.progressRecalling')
    if (progress.phase === 'planning') return t('memory.letter.progressPlanning')
    if (progress.phase === 'writing') return t('memory.letter.progressWriting')
    if (progress.phase === 'polishing') return t('memory.letter.progressPolishing')
    if (progress.phase === 'saving') return t('memory.letter.progressSaving')
    return t('memory.letter.progressCollecting', { year: progress.year })
  })()

  const percent = (() => {
    if (!progress || progress.total_steps <= 0) return 10
    if (progress.phase === 'collecting') return 10
    if (progress.phase === 'recalling') return 42
    if (progress.phase === 'planning') return 66
    if (progress.phase === 'writing') return 82
    if (progress.phase === 'polishing') return 93
    if (progress.phase === 'saving') return 98
    return 42
  })()

  return (
    <div
      role="status"
      aria-live="polite"
      className="letter-floating-notice fixed bottom-5 right-5 z-40 w-[332px] max-w-[calc(100vw-2.5rem)] p-4"
    >
      {generating && (
        <div className="space-y-2.5">
          <div className="flex items-start gap-3">
            <img src={logoUrl} alt="" className="mt-0.5 h-8 w-8 shrink-0 rounded-lg border border-[var(--letter-paper-edge)] bg-[var(--letter-paper)] p-1 object-contain" />
            <div className="min-w-0 flex-1">
              <div className="flex items-center justify-between gap-2">
                <p className="truncate text-xs font-semibold" style={{ color: 'var(--letter-ink)' }}>
                  {t('memory.letter.toastWritingTitle', { year: progress?.year ?? new Date().getFullYear() })}
                </p>
                <span className="shrink-0 text-[11px] tabular-nums" style={{ color: 'var(--letter-ink-muted)' }}>
                  {t('memory.letter.progressElapsedShort', { seconds: elapsed })}
                </span>
              </div>
              <p className="mt-0.5 truncate text-xs" style={{ color: 'var(--letter-ink-muted)' }}>
                {progressText}
              </p>
            </div>
          </div>

          <div className="h-1.5 w-full overflow-hidden rounded-full" style={{ backgroundColor: 'var(--letter-quote-bg)' }}>
            <div
              className="h-full rounded-full transition-all duration-500 ease-out"
              style={{ width: `${percent}%`, backgroundColor: 'var(--letter-seal)' }}
            />
          </div>

          <div className="flex items-center justify-between text-[11px]">
            <button
              type="button"
              onClick={onOpenLetterPage}
              className="font-medium hover:underline"
              style={{ color: 'var(--letter-seal)' }}
            >
              {t('memory.letter.toastViewProgress')}
            </button>
            <button
              type="button"
              onClick={() => void cancelGeneration()}
              className="hover:underline"
              style={{ color: 'var(--letter-ink-muted)' }}
            >
              {t('memory.letter.cancelAction')}
            </button>
          </div>
        </div>
      )}

      {!generating && deliveredLetter && (
        <div className="space-y-3">
          <div className="flex items-start gap-3">
            <img src={logoUrl} alt="" className="mt-0.5 h-9 w-9 shrink-0 rounded-lg border border-[var(--letter-paper-edge)] bg-[var(--letter-paper)] p-1 object-contain" />
            <div className="min-w-0 flex-1">
              <p className="text-xs font-semibold" style={{ color: 'var(--letter-ink)' }}>
                {t('memory.letter.toastDeliveredTitle', { year: deliveredLetter.year })}
              </p>
              <p className="mt-0.5 truncate text-xs" style={{ color: 'var(--letter-ink-muted)' }}>
                {deliveredLetter.title}
              </p>
            </div>
            <button
              type="button"
              onClick={dismissDeliveryToast}
              aria-label={t('common.close')}
              className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md hover:bg-[var(--letter-quote-bg)]"
              style={{ color: 'var(--letter-ink-muted)' }}
            >
              <X size={13} />
            </button>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                onOpenLetterPage()
                openReadingModal(deliveredLetter)
              }}
              className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold text-white transition-opacity hover:opacity-90"
              style={{ backgroundColor: 'var(--letter-seal)' }}
            >
              <BookOpen size={13} />
              {t('memory.letter.readInModal')}
            </button>
            <button
              type="button"
              onClick={() => {
                onOpenLetterPage()
                openShareModal(deliveredLetter)
              }}
              className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-lg border px-3 py-1.5 text-xs font-medium hover:bg-[var(--letter-quote-bg)]"
              style={{ borderColor: 'var(--letter-paper-edge)', color: 'var(--letter-ink)' }}
            >
              <ImageDown size={13} />
              {t('memory.letter.sharePoster')}
            </button>
          </div>
        </div>
      )}

      {!generating && !deliveredLetter && deliveryError && (
        <div className="flex items-start gap-2.5">
          <AlertCircle size={16} className="mt-0.5 shrink-0 text-red-500" />
          <div className="min-w-0 flex-1 space-y-1.5">
            <p className="text-xs font-semibold" style={{ color: 'var(--letter-ink)' }}>
              {t('memory.letter.toastErrorTitle')}
            </p>
            <p className="line-clamp-2 text-xs leading-5" style={{ color: 'var(--letter-ink-muted)' }}>
              {deliveryError}
            </p>
            <button
              type="button"
              onClick={() => {
                dismissDeliveryToast()
                onOpenLetterPage()
              }}
              className="text-[11px] font-medium hover:underline"
              style={{ color: 'var(--letter-seal)' }}
            >
              {t('memory.letter.toastViewProgress')}
            </button>
          </div>
          <button
            type="button"
            onClick={dismissDeliveryToast}
            aria-label={t('common.close')}
            className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md hover:bg-[var(--letter-quote-bg)]"
            style={{ color: 'var(--letter-ink-muted)' }}
          >
            <X size={13} />
          </button>
        </div>
      )}
    </div>
  )
}
