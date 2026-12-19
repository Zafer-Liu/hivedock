import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { subscribeDreaming } from '../lib/dreamingUpdates'
import { useTranslation } from 'react-i18next'
import { ChevronRight, Moon } from 'lucide-react'
import type { DreamingStatusView } from '../types/memory'
import { dreamDisplayStatus, isDreamReviewActive, isDreamScreening } from '../lib/dreamingStatus'
import { DreamingActivity } from './DreamingScene'

/** Do not load the review journal or keep polling while a different page is visible. */
export function DreamingSummary({ active, onOpen }: { active: boolean; onOpen: () => void }) {
  const { t, i18n } = useTranslation()
  const [view, setView] = useState<DreamingStatusView | null>(null)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    if (!active) return
    let disposed = false
    const unsubscribe = subscribeDreaming(async () => {
      try {
        const next = await invoke<DreamingStatusView>('memory_dreaming_config_get', { deferPending: true })
        if (!disposed) { setView(next); setFailed(false) }
      } catch {
        if (!disposed) setFailed(true)
      }
    })
    return () => { disposed = true; unsubscribe() }
  }, [active])
  const run = view?.latest_run
  const status = run ? dreamDisplayStatus(run, view) : null
  return <button type="button" className="app-home-row group flex-wrap focus-visible:ring-2 focus-visible:ring-blue-500" onClick={onOpen}>
    <span className="app-home-row-icon"><Moon size={18} aria-hidden="true" /></span>
    <span className="min-w-0 flex-1 space-y-0.5">
      <span className="block text-sm font-semibold">{t('nav.memoryDreaming')}</span>
      <span className="flex flex-wrap gap-x-3 text-xs tabular-nums text-[var(--app-secondary)]">
        {failed ? t('memory.sectionLoadFailed') : !view ? t('common.loading') : <>
          <span>{t(view.config.enabled ? 'memory.dreamingAutoOn' : 'memory.dreamingAutoOff')}</span>
          {status && <span className="inline-flex items-center gap-1.5">
            {t(`memory.dreamingStatus_${status}`, { defaultValue: status })}
            {active && run && isDreamReviewActive(run, status) && <DreamingActivity />}
          </span>}
          {status === 'running' && run && isDreamScreening(run) &&
            <span>{t('memory.dreamingMetricScanned', { total: run.scanned_count.toLocaleString(i18n.language) })}</span>}
          {status === 'running' && run && run.summary.total_clusters > 0 && <span>{isDreamScreening(run)
            ? t('memory.dreamingReviewGrowing', { reviewed: run.clusters_reviewed.toLocaleString(i18n.language),
              pending: Math.max(0, run.summary.total_clusters - run.clusters_reviewed).toLocaleString(i18n.language) })
            : t('memory.dreamingClusterProgress', { count: run.clusters_reviewed, total: run.summary.total_clusters })}</span>}
          {view.config.mode !== 'full_auto' && run && run.pending_review_count > 0 && <span className="font-medium text-[var(--app-accent)]">{t('memory.dreamingMetricPending', { count: run.pending_review_count })}</span>}
        </>}
      </span>
    </span>
    <ChevronRight className="shrink-0 text-[var(--app-secondary)]" size={16} aria-hidden="true" />
  </button>
}
