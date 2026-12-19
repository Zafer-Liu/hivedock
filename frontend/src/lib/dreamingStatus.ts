import type { DreamingStatusView, DreamRunRecord } from '../types/memory'

// A paged run may publish proposals before screening is finished. Legacy
// one-shot plans have a review ID but no page counter.
export function isDreamScreening(run: DreamRunRecord) {
  return !run.summary.queue_planned && run.summary.single_retry_cluster == null
    && (!run.refinement_run_id || run.summary.queue_pages > 0)
}

// Use the live, normalized status, not a persisted 'running' flag left over
// from a previous process. A review can still be busy while the scan waits.
export function isDreamReviewActive(run: DreamRunRecord, status: string) {
  const { summary } = run
  if (status !== 'running' || summary.review_wait) return false
  if (!isDreamScreening(run)) return true
  return !!(summary.scanning_with_review || summary.review_interleaved)
    && run.clusters_reviewed < summary.total_clusters
}

// Old runs stored free text rather than a code for internal slice breaks.
export function wasSliceBreak(run: DreamRunRecord) {
  return run.status === 'paused_budget' && run.summary.pause_reason?.startsWith('本段已达到运行时长或调用次数上限')
}

export function dreamDisplayStatus(run: DreamRunRecord, view: DreamingStatusView | null) {
  if (wasSliceBreak(run)) return 'paused_saved'
  // A saved status can outlive the worker or the daily limit that stopped it.
  if (run.status === 'running' && (!view?.running || view.active_dream_id !== run.id)) return 'paused_saved'
  if (view && run.status === 'paused_daily' && run.id === view.queued_dream_id && !view.daily_blocked) return 'paused_saved'
  return run.status
}
