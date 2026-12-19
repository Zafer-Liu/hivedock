import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { invoke } from '@tauri-apps/api/core'
import { AlertCircle, AlertTriangle, ChevronLeft, ChevronRight, Info, RotateCw } from 'lucide-react'
import type { DreamFailurePage, DreamRetry, DreamRunRecord } from '../types/memory'
import { useMemoryFields } from '../store/memoryStore'
import { DreamingEmpty } from './DreamingScene'
import { memoryMessage } from '../lib/memoryMessages'
import { formatLocalDateMinute as formatTime } from '../lib/dateTime'

const PAGE_SIZE = 12

export function DreamingFailures({ job, active, disabled, onRetry }: {
  job: DreamRunRecord; active: boolean; disabled: boolean; onRetry: (target: DreamRetry) => void
}) {
  const { t } = useTranslation()
  const { memoryDomains } = useMemoryFields('memoryDomains')
  const [page, setPage] = useState(0)
  const [result, setResult] = useState<{ page: number; data: DreamFailurePage } | null>(null)
  const [error, setError] = useState('')
  const data = result?.page === page ? result.data : null
  useEffect(() => {
    if (!active) return
    let obsolete = false
    void invoke<DreamFailurePage>('memory_dreaming_failures', { dreamId: job.id, offset: page * PAGE_SIZE, limit: PAGE_SIZE })
      .then((next) => {
        if (obsolete) return
        setError('')
        if (page > 0 && page * PAGE_SIZE >= next.total) { setPage(Math.max(0, Math.ceil(next.total / PAGE_SIZE) - 1)); return }
        setResult({ page, data: next })
      }).catch((cause: unknown) => { if (!obsolete) setError(String(cause)) })
    return () => { obsolete = true }
  }, [active, job, page])

  return <section className="space-y-3">
    {error ? <div role="alert" className="dream-banner" data-tone="danger">
      <AlertCircle size={15} aria-hidden="true" className="mt-0.5 shrink-0" />
      <p className="text-xs">{memoryMessage(error, t)}</p>
    </div>
      : !data ? <p role="status" className="text-sm text-[var(--app-secondary)]">{t('common.loading')}</p>
      : data.legacy ? <div role="status" className="dream-banner" data-tone="info">
        <Info size={15} aria-hidden="true" className="mt-0.5 shrink-0 text-[var(--app-accent)]" />
        <p className="text-sm">{t('memory.dreamingLegacyQueue')}</p>
      </div>
      : !data.total ? <DreamingEmpty>{t('memory.dreamingNoFailures')}</DreamingEmpty>
      : <>
        <div className="flex flex-wrap items-center gap-2.5">
          <h2 className="text-sm font-semibold">{t('memory.dreamingFailureTotal', { count: data.total })}</h2>
          <span className="dream-badge" data-tone="warning">{data.total}</span>
        </div>
        {data.active_cluster_id != null && data.rows.some((row) => row.cluster_id !== data.active_cluster_id) &&
          <div className="dream-banner" data-tone="info">
            <Info size={15} aria-hidden="true" className="mt-0.5 shrink-0 text-[var(--app-accent)]" />
            <p className="text-xs">{t('memory.dreamingResumeFirst')}</p>
          </div>}
        <ul className="dream-card divide-y divide-[var(--app-stroke)] overflow-hidden">
          {data.rows.map((row, index) => <li key={row.cluster_id} className="flex flex-wrap items-center justify-between gap-3 px-4 py-3.5 transition-colors hover:bg-[var(--app-hover)]">
            <div className="min-w-0 flex-1 space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <p className="break-words text-sm font-medium">{row.domain === 'unclassified' ? t('memory.refinementUnclassified') : memoryDomains.find((domain) => domain.id === row.domain)?.name ?? t('memory.dreamingGroup')}</p>
                {row.cluster_id === data.active_cluster_id && <span className="dream-badge" data-tone="warning">{t('memory.dreamingUnfinishedGroup')}</span>}
              </div>
              <p className="text-xs text-[var(--app-secondary)] tabular-nums">{t('memory.dreamingFailureCounts', { targets: row.targets, failures: row.failures })}{row.failed_at && ` · ${formatTime(row.failed_at)}`}</p>
              <p className="inline-flex items-center gap-1.5 text-xs text-amber-800 dark:text-amber-200">
                <AlertTriangle size={12} aria-hidden="true" className="shrink-0" />
                {row.reason.startsWith('http_')
                  ? t(row.reason === 'http_429' ? 'memory.dreamingRateLimited' : 'memory.dreamingHttpFailure')
                  : t(row.reason === 'review' ? 'memory.dreamingRequestFailure' : 'memory.dreamingIncomplete')}
              </p>
            </div>
            <button type="button" className="dream-btn shrink-0" disabled={disabled || (data.active_cluster_id != null && data.active_cluster_id !== row.cluster_id)}
              aria-label={t('memory.dreamingRetryGroup', { number: page * PAGE_SIZE + index + 1 })}
              onClick={() => onRetry({ dream_id: job.id, cluster_id: row.cluster_id, failures: row.failures })}>
              <RotateCw size={14} aria-hidden="true" />{t('memory.dreamingRetryOne')}
            </button>
          </li>)}
        </ul>
        {data.total > PAGE_SIZE && <div className="flex items-center justify-end gap-1.5 text-xs tabular-nums">
          <button type="button" className="dream-icon-btn border border-[var(--app-control-stroke)]" disabled={page === 0} onClick={() => setPage(page - 1)} aria-label={t('memory.dreamingPrevPage')}><ChevronLeft size={14} aria-hidden="true" /></button>
          <span className="min-w-12 text-center font-medium">{page + 1} / {Math.ceil(data.total / PAGE_SIZE)}</span>
          <button type="button" className="dream-icon-btn border border-[var(--app-control-stroke)]" disabled={(page + 1) * PAGE_SIZE >= data.total} onClick={() => setPage(page + 1)} aria-label={t('memory.dreamingNextPage')}><ChevronRight size={14} aria-hidden="true" /></button>
        </div>}
      </>}
  </section>
}
