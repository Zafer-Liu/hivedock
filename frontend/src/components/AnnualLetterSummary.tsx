import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { BookOpen, ChevronRight, Feather, Loader2 } from 'lucide-react'
import { useAnnualLetterStore } from '../store/annualLetterStore'

/** Compact entry card on Memory Center reading live background state from annualLetterStore. */
export function AnnualLetterSummary({ active, onOpen }: { active: boolean; onOpen: () => void }) {
  const { t } = useTranslation()
  const overview = useAnnualLetterStore((s) => s.overview)
  const generating = useAnnualLetterStore((s) => s.generating)
  const progress = useAnnualLetterStore((s) => s.progress)
  const loadError = useAnnualLetterStore((s) => s.loadError)
  const loadOverview = useAnnualLetterStore((s) => s.loadOverview)
  const openReadingModal = useAnnualLetterStore((s) => s.openReadingModal)

  useEffect(() => {
    if (!active) return
    void loadOverview()
  }, [active, loadOverview])

  const latest = overview?.letters[0] ?? null
  const activeDays = overview?.active_days_count ?? 0
  const hasMemories = overview
    ? overview.year_l1_count > 0 || overview.custom_count > 0 || overview.l2_snapshot_count > 0 || overview.has_l3_profile
    : false

  const subtitle = generating
    ? progress?.phase === 'monthly'
      ? t('memory.letter.progressMonthly', {
          label: progress.period_label ?? t('memory.letter.monthLabel', { month: progress.month ?? 1 }),
          step: progress.current_step,
          total: Math.max(1, progress.total_steps),
        })
      : progress?.phase === 'recalling'
        ? progress.period_label || t('memory.letter.progressRecalling')
        : progress?.phase === 'planning'
          ? t('memory.letter.progressPlanning')
          : progress?.phase === 'writing'
          ? t('memory.letter.progressWriting')
          : progress?.phase === 'polishing'
            ? t('memory.letter.progressPolishing')
            : progress?.phase === 'saving'
              ? t('memory.letter.progressSaving')
              : t('memory.letter.progressCollecting', { year: overview?.selected_year ?? new Date().getFullYear() })
    : loadError
      ? t('memory.sectionLoadFailed')
      : !overview
        ? t('common.loading')
        : latest
          ? activeDays > 0
            ? t('memory.letter.summaryArchivedDays', {
                count: overview.letters.length,
                year: overview.selected_year,
                days: activeDays,
              })
            : t('memory.letter.summaryArchivedPlain', {
                count: overview.letters.length,
                year: overview.selected_year,
              })
          : hasMemories
            ? activeDays > 0
              ? t('memory.letter.summaryReadyDays', {
                  year: overview.selected_year,
                  days: activeDays,
                })
              : t('memory.letter.summaryReady', {
                  year: overview.selected_year,
                })
            : overview.connected_agent_count === 0 && overview.pending_session_count === 0 && overview.session_count === 0
              ? t('memory.letter.summaryNeedAgent')
              : overview.pending_session_count > 0 || overview.session_count > 0
                ? t('memory.letter.summaryPendingExtract', {
                    count: Math.max(overview.pending_session_count, overview.session_count),
                  })
                : t('memory.letter.summaryEmpty')

  return (
    <div
      role="button"
      tabIndex={0}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault()
          onOpen()
        }
      }}
      className="app-home-row group cursor-pointer flex-wrap focus-visible:ring-2 focus-visible:ring-blue-500"
    >
      <span className="app-home-row-icon">
        {generating ? (
          <Loader2 size={18} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />
        ) : (
          <Feather size={18} aria-hidden="true" />
        )}
      </span>
      <span className="min-w-0 flex-1 space-y-0.5">
        <span className="flex items-center gap-2 text-sm font-semibold">
          <span>{t('nav.memoryLetter')}</span>
          {overview && (
            <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-[var(--app-accent)]">
              {overview.selected_year}
            </span>
          )}
        </span>
        <span className="block truncate text-xs tabular-nums text-[var(--app-secondary)]">
          {subtitle}
        </span>
      </span>

      {latest && !generating && (
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation()
            openReadingModal(latest)
          }}
          className="inline-flex shrink-0 items-center gap-1 rounded-full border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
        >
          <BookOpen size={12} />
          {t('memory.letter.readInModal')}
        </button>
      )}
      <ChevronRight className="shrink-0 text-[var(--app-secondary)]" size={16} aria-hidden="true" />
    </div>
  )
}
