import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { useTranslation } from 'react-i18next'
import { ChevronRight, Clock3, Info, Loader2, RotateCcw } from 'lucide-react'
import { formatLocalDateTime } from '../lib/dateTime'
import { isDreamScreening } from '../lib/dreamingStatus'
import type { DreamRunRecord, DreamScanProgress } from '../types/memory'
import { DreamingActivity, DreamingScene } from './DreamingScene'

// Only the visible, running overview reads the small inner-page snapshot.
// The clock measures time since a committed update, never since a successful poll.
function useScanActivity(run: DreamRunRecord, enabled: boolean) {
  const [sample, setSample] = useState<DreamScanProgress | null>(null)
  const [unavailable, setUnavailable] = useState(false)
  const [now, setNow] = useState(Date.now)
  const dreamId = run.id
  useEffect(() => {
    if (!enabled) return
    let disposed = false
    let pending = false
    async function refresh() {
      if (pending || disposed) return
      pending = true
      try {
        const next = await invoke<DreamScanProgress | null>('memory_dreaming_scan_progress', { dreamId })
        if (!disposed) { setSample(next); setUnavailable(false) }
      } catch {
        if (!disposed) setUnavailable(true)
      } finally {
        pending = false
      }
    }
    void refresh()
    const poll = window.setInterval(refresh, 2000)
    const clock = window.setInterval(() => setNow(Date.now()), 1000)
    return () => { disposed = true; window.clearInterval(poll); window.clearInterval(clock) }
  }, [dreamId, enabled])

  // The run can commit its target page while the inner-page read is in flight.
  const batch = sample?.scanned_count === run.scanned_count ? sample : null
  const at = Math.max(run.summary.scan_progress_at_ms ?? 0, batch?.updated_at_ms ?? 0)
  const seconds = at ? Math.max(0, Math.floor((now - at) / 1000)) : null
  return { compared: batch?.compared ?? 0, seconds, unavailable, waiting: unavailable || (seconds !== null && seconds >= 45) }
}

export function DreamingOverview({ active, run, status, checkpoint, reviewActive, historical, canUndo, undoing, onUndo, onReview, showInbox }: {
  active: boolean
  showInbox: boolean
  reviewActive: boolean
  run: DreamRunRecord
  status: string
  checkpoint: number
  historical: boolean
  canUndo: boolean
  undoing: boolean
  onUndo: () => void
  onReview: () => void
}) {
  const { t, i18n } = useTranslation()
  const number = new Intl.NumberFormat(i18n.language)
  const { summary } = run
  const screening = isDreamScreening(run)
  const planning = status === 'running' && screening
  const awaiting = Math.max(0, summary.total_clusters - run.clusters_reviewed)
  const scanningStatus = summary.scanning_with_review ? 'memory.dreamingParallel'
    : summary.review_interleaved ? 'memory.dreamingInterleaved' : 'memory.dreamingQueuePlanning'
  const heading = planning ? t(scanningStatus)
    : status === 'running' && summary.queue_planned && !awaiting ? t('memory.dreamingFinishing')
    : t(`memory.dreamingStatus_${status}`, { defaultValue: status })
  const scan = useScanActivity(run, active && planning)
  const scanState = !planning ? undefined : !active || scan.waiting ? 'waiting' : 'live'
  const scanAge = scan.unavailable ? t('memory.dreamingScanUnavailable')
    : scan.seconds === null ? t('memory.dreamingScanUnknown')
    : scan.seconds < 3 ? t('memory.dreamingScanFresh')
    : t(scan.waiting && (summary.scanning_with_review || summary.review_interleaved) ? 'memory.dreamingScanAgeDuringReview'
      : scan.waiting ? 'memory.dreamingScanWaiting' : 'memory.dreamingScanAge', { seconds: number.format(scan.seconds) })
  const pending = Math.max(0, run.pending_review_count - run.conflicts_count)
  const progress = summary.total_clusters > 0 && (summary.queue_planned || (!summary.queue_pages && !!run.refinement_run_id))
  const breakdown = [
    ['merged', summary.auto_merged], ['metadata', summary.auto_metadata],
    ['archived', summary.auto_archived], ['rewritten', summary.auto_rewritten],
    ['resolved', summary.auto_resolved ?? 0],
  ] as const
  const changes = breakdown.filter(([, value]) => value > 0)
    .map(([kind, value]) => t(`memory.dreamingChange_${kind}`, { count: value }))
  const reviewLabel = showInbox && pending ? t('memory.dreamingReviewPending', { count: pending })
    : showInbox && run.conflicts_count ? t('memory.dreamingReviewConflicts', { count: run.conflicts_count })
    : t('memory.dreamingViewProcessed')
  const badgeTone = status === 'running' ? 'accent'
    : status === 'completed' ? 'success'
    : status === 'failed' || status === 'undo_blocked' ? 'danger'
    : status.startsWith('paused_') || status === 'retry_wait' || status === 'yielded_busy' ? 'warning'
    : 'neutral'
  const percentDone = summary.total_clusters > 0
    ? Math.min(100, Math.round((run.clusters_reviewed / summary.total_clusters) * 100))
    : 0

  return <section className="space-y-3 text-sm">
    <DreamingScene status={status} checkpoint={checkpoint} screening={scanState} reviewActive={reviewActive}>
      <div className="space-y-3.5 tabular-nums">
        <div className="space-y-1.5">
          <div className="flex flex-wrap items-center gap-2">
            <h2 aria-live="polite" className="flex items-center gap-2 text-xl font-semibold leading-tight tracking-tight">
              {heading}
              {reviewActive && <DreamingActivity />}
            </h2>
            <span className="dream-badge" data-tone={badgeTone}>
              {t(`memory.dreamingStatus_${status}`, { defaultValue: status })}
            </span>
          </div>
          <p className="flex flex-wrap items-center gap-x-1.5 text-xs text-[var(--app-secondary)]">
            <Clock3 size={12} aria-hidden="true" className="shrink-0 opacity-75" />
            <span>{t(historical ? 'memory.dreamingPastRun' : 'memory.dreamingLatestDiary')}</span>
            <time dateTime={run.started_at}>{formatLocalDateTime(run.started_at)}</time>
          </p>
        </div>
        <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1 leading-5">
          <p className="font-medium">{t('memory.dreamingMetricScanned', { total: number.format(run.scanned_count) })}</p>
          {run.skipped_clean_count > 0 && <p className="text-xs text-[var(--app-secondary)]">{t('memory.dreamingMetricSkipped', { total: number.format(run.skipped_clean_count) })}</p>}
        </div>
        {planning && <div className="dream-scan-activity text-xs leading-5">
          <span role="timer" aria-live="off">{scanAge}</span>
          {scan.compared > 0 && <span className="text-[var(--app-secondary)]">{t('memory.dreamingScanCompared', { total: number.format(scan.compared) })}</span>}
        </div>}
        {screening && summary.total_clusters > 0 && <div className="space-y-1 text-sm">
          <p>{t('memory.dreamingReviewGrowing', { reviewed: number.format(run.clusters_reviewed), pending: number.format(awaiting) })}</p>
          {planning && summary.review_wait && <p role="status" className="text-xs leading-5 text-[var(--app-secondary)]">
            {t(summary.review_wait === 'paused_daily' ? 'memory.dreamingReviewBudgetWait'
              : summary.review_wait === 'retry_wait' ? 'memory.dreamingReviewProviderWait' : 'memory.dreamingReviewWaiting')}
          </p>}
        </div>}
        {progress && <div className="max-w-sm space-y-1.5">
          <div className="flex items-center justify-between gap-2 text-xs">
            <span>{t('memory.dreamingClusterProgress', { count: run.clusters_reviewed, total: summary.total_clusters })}</span>
            {run.clusters_reviewed < summary.total_clusters && <span className="font-medium text-[var(--app-secondary)]">{percentDone}%</span>}
          </div>
          {run.clusters_reviewed < summary.total_clusters && <div className="dream-progress" role="progressbar"
            aria-label={t('memory.dreamingProgress')} aria-valuenow={run.clusters_reviewed} aria-valuemin={0} aria-valuemax={summary.total_clusters}>
            <div className="dream-progress-fill" style={{ transform: `scaleX(${percentDone / 100})` }} />
          </div>}
        </div>}
      </div>
    </DreamingScene>
    {summary.missing_vectors > 0 && <div className="dream-banner" data-tone="info">
      <Info size={15} aria-hidden="true" className="mt-0.5 shrink-0 text-[var(--app-accent)]" />
      <p className="text-xs">{t('memory.dreamingRecheck', { count: summary.missing_vectors })}</p>
    </div>}
    {(run.auto_applied_count > 0 || summary.reversible_count > 0 || !!summary.auto_kept || !!summary.auto_deleted_l1 || !!summary.auto_purged_l0) && (
      <div className="dream-card flex flex-wrap items-center justify-between gap-4 p-4">
        <div className="min-w-0 space-y-2">
          <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1 tabular-nums">
            {run.auto_applied_count > 0 && <p className="font-semibold">{t('memory.dreamingMetricAutoApplied', { count: run.auto_applied_count })}</p>}
            {!!summary.auto_kept && <p className="text-xs text-[var(--app-secondary)]">{t('memory.dreamingKept', { count: summary.auto_kept })}</p>}
          </div>
          {(changes.length > 0 || summary.undo_restored_count > 0) && <div className="flex flex-wrap gap-1.5">
            {changes.map((label) => <span key={label} className="dream-badge" data-tone="neutral">{label}</span>)}
            {summary.undo_restored_count > 0 && <span className="dream-badge" data-tone="accent">{t('memory.dreamingRestored', { count: summary.undo_restored_count })}</span>}
          </div>}
          {((summary.auto_deleted_l1 ?? 0) > 0 || (summary.auto_purged_l0 ?? 0) > 0) && <p className="text-xs text-amber-800 dark:text-amber-200">
            {t('memory.dreamingAutoDeletedBreakdown', { l1: summary.auto_deleted_l1 ?? 0, l0: summary.auto_purged_l0 ?? 0 })}
          </p>}
        </div>
        {canUndo && summary.reversible_count > 0 && <button type="button" disabled={undoing} onClick={onUndo} className="dream-btn">
          {undoing ? <Loader2 size={14} aria-hidden="true" className="animate-spin motion-reduce:animate-none" /> : <RotateCcw size={14} aria-hidden="true" />}
          {t(undoing ? 'memory.dreamingUndoing' : 'memory.dreamingUndo')}
        </button>}
      </div>
    )}
    <div className="dream-card-layer flex flex-wrap items-center gap-x-5 gap-y-2 px-4 py-3 text-xs text-[var(--app-secondary)] tabular-nums">
      <span>{t('memory.dreamingMetricCalls', { count: run.llm_calls })}</span>
      {summary.local_tracking && summary.local_reviewed_clusters > 0 && <span>{t('memory.dreamingMetricLocal', { count: summary.local_reviewed_clusters })}</span>}
      {run.refinement_run_id && <button type="button" onClick={onReview}
        className="ml-auto inline-flex min-h-8 items-center gap-1 rounded-md px-2.5 text-sm font-medium text-[var(--app-accent)] hover:bg-[var(--app-accent-soft)]">
        {reviewLabel}<ChevronRight size={15} aria-hidden="true" />
      </button>}
    </div>
  </section>
}
