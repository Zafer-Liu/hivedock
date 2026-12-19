import { useCallback, useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { subscribeDreaming } from '../lib/dreamingUpdates'
import { memoryMessage } from '../lib/memoryMessages'
import { useTranslation } from 'react-i18next'
import { AlertCircle, AlertTriangle, ArrowLeft, CheckCircle2, ChevronRight, Clock3, Loader2, Pause, Play, RefreshCw, SlidersHorizontal, Trash2 } from 'lucide-react'
import { formatLocalDateTime } from '../lib/dateTime'
import { dreamDisplayStatus, isDreamReviewActive, wasSliceBreak } from '../lib/dreamingStatus'
import { useDreamingPending, useDreamingReport } from '../hooks/useDreamingResults'
import { useConfirmDialog } from './ConfirmDialog'
import { DreamBudgetEditor, DreamBudgetUsage } from './DreamingBudget'
import { DreamingOverview } from './DreamingOverview'
import { DreamingEmpty } from './DreamingScene'
import { DreamingHealth } from './DreamingHealth'
import { DreamingFailures } from './DreamingFailures'
import { DreamingReview, type ReviewOperation } from './DreamingReview'
import type { DreamingConfig, DreamingMode, DreamingStatusView, DreamRunRecord, DreamReviewView, DreamRetry, RefinementSelection } from '../types/memory'

function runStatusTone(status: string) {
  if (status === 'running') return 'accent'
  if (status === 'completed') return 'success'
  if (status === 'failed' || status === 'undo_blocked') return 'danger'
  if (status.startsWith('paused_') || status === 'retry_wait' || status === 'yielded_busy') return 'warning'
  return 'neutral'
}

const triggerFields = [
  ['interval_hours', 'dreamingIntervalHours', 6, 168],
  ['min_new_memories', 'dreamingMinNew', 5, 500],
  ['idle_minutes', 'dreamingIdleMinutes', 3, 60],
] as const
const hours = Array.from({ length: 24 }, (_, hour) => hour)

const sections = ['overview', 'pending', 'conflicts', 'processed', 'failures', 'history', 'health', 'settings'] as const
type Section = typeof sections[number]

export function MemoryDreamingPanel({ active, onChanged }: { active: boolean; onChanged: () => Promise<void> }) {
  const { t, i18n } = useTranslation()
  const { confirm, confirmDialog } = useConfirmDialog()
  const [status, setStatus] = useState<DreamingStatusView | null>(null)
  const [history, setHistory] = useState<DreamRunRecord[]>([])
  const [historyPages, setHistoryPages] = useState(1)
  const [loadingHistory, setLoadingHistory] = useState(false)
  const [hasOlder, setHasOlder] = useState(false)
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [requestedSection, setSection] = useState<Section>('overview')
  const latestRun = history[0] ?? status?.latest_run ?? null
  const activeRun = selectedId ? history.find((item) => item.id === selectedId) ?? null : latestRun
  const inboxRequested = requestedSection === 'pending' || requestedSection === 'conflicts'
  // Changing the default never hands a past human decision to the model.
  const historicalInbox = selectedId && activeRun?.pending_review_count && (inboxRequested || selectedId !== latestRun?.id)
  const hideInbox = activeRun?.summary.auto_decisions || (status?.config.mode === 'full_auto' && !historicalInbox)
  const section = hideInbox && inboxRequested ? 'processed' : requestedSection
  const reviewing = section === 'pending' || section === 'conflicts' || section === 'processed'
  const reviewId = reviewing && activeRun?.refinement_run_id ? activeRun.id : null
  const [reviewRefresh, setReviewRefresh] = useState(0)
  const [review, setReview] = useState<DreamReviewView | null>(null)
  const refreshSequence = useRef(0)
  const refreshing = useRef<number | null>(null)
  const historyHead = useRef<string | null>(null)
  const [reviewLoading, setReviewLoading] = useState(false)
  const [reviewWriting, setReviewWriting] = useState(false)
  const [ending, setEnding] = useState(false)
  const [clock, setClock] = useState(() => Date.now())
  const [saving, setSaving] = useState(false)
  const [starting, setStarting] = useState(false)
  const [undoingId, setUndoingId] = useState<string | null>(null)
  const [deletingId, setDeletingId] = useState<string | null>(null)
  const [clearing, setClearing] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  const refresh = useCallback(async (progressOnly = false) => {
    if (progressOnly && refreshing.current !== null) return
    const request = ++refreshSequence.current
    refreshing.current = request
    const firstPage = () => invoke<DreamRunRecord[]>('memory_dreaming_history', { limit: 50, before: null })
    try {
      const [view, first] = await Promise.all([
        invoke<DreamingStatusView>('memory_dreaming_config_get', { deferPending: true }),
        progressOnly ? null : firstPage(),
      ])
      if (request !== refreshSequence.current) return
      const latest = view.latest_run
      // A committed page or group changes only the active diary. Retain all
      // loaded history pages unless the head changed or the worker exited.
      if (progressOnly && latest && latest.id === view.active_dream_id && latest.id === historyHead.current) {
        setStatus(view)
        setClock(Date.now())
        setHistory(previous => [latest, ...previous.slice(1)])
        return
      }
      const runs = first ?? await firstPage()
      if (request !== refreshSequence.current) return
      for (let page = 1; page < historyPages && runs.length === page * 50; page++) {
        const older = await invoke<DreamRunRecord[]>('memory_dreaming_history', { limit: 50, before: runs.at(-1)?.id })
        if (request !== refreshSequence.current) return
        runs.push(...older)
      }
      historyHead.current = runs[0]?.id ?? null
      setHasOlder(runs.length === historyPages * 50)
      setStatus(view)
      setClock(Date.now())
      setHistory(runs)
    } catch (cause) {
      if (request === refreshSequence.current) setError(String(cause))
    } finally {
      if (refreshing.current === request) refreshing.current = null
      if (request === refreshSequence.current) setLoadingHistory(false)
    }
  }, [historyPages])

  useEffect(() => {
    if (!active) return
    const unsubscribe = subscribeDreaming(refresh)
    return () => { refreshSequence.current += 1; unsubscribe() }
  }, [active, refresh])

  useEffect(() => {
    if (!active || !status?.running) return
    const timer = window.setInterval(() => { void refresh(true) }, 15_000)
    return () => window.clearInterval(timer)
  }, [active, status?.running, refresh])

  useEffect(() => {
    // Slice progress is event-driven. While waiting, refresh promptly so the
    // Resume button becomes available when a provider retry deadline passes.
    if (!active || !status?.queued_dream_id || status.running) return
    const timer = window.setInterval(() => setClock(Date.now()), 15_000)
    return () => window.clearInterval(timer)
  }, [active, status?.queued_dream_id, status?.running])

  const resetAt = status?.daily_usage.reset_at
  useEffect(() => {
    if (!active || !resetAt) return
    const delay = Date.parse(resetAt) - Date.now()
    if (!Number.isFinite(delay)) return
    const timer = window.setTimeout(() => { void refresh() }, Math.max(1000, delay + 500))
    return () => window.clearTimeout(timer)
  }, [active, resetAt, refresh])

  async function updateConfig(patch: Partial<DreamingConfig>) {
    if (!status || saving) return
    setSaving(true)
    setError(null)
    try {
      const next = await invoke<DreamingStatusView>('memory_dreaming_config_set', {
        config: { ...status.config, ...patch }, deferPending: true,
      })
      refreshSequence.current += 1
      setStatus(next)
      void refresh()
      setNotice(t('memory.dreamingSaved'))
      window.setTimeout(() => setNotice((prev) => (prev === t('memory.dreamingSaved') ? null : prev)), 2400)
    } catch (cause) {
      setError(String(cause))
    } finally {
      setSaving(false)
    }
  }

  async function handleRunNow(retry?: DreamRetry) {
    if (starting || status?.running || reviewWriting || saving) return
    setStarting(true)
    setError(null)
    setNotice(null)
    try {
      if (retry && !await confirm({ title: t('memory.dreamingRetryOne'),
        message: t('memory.dreamingRetryConfirm'), confirmLabel: t('common.retry') })) return
      const created = await invoke<DreamRunRecord>('memory_dreaming_run_now', { retry: retry ?? null })
      if (!retry) selectSection('overview', created.id)
      await refresh()
    } catch (cause) {
      setError(String(cause))
    } finally {
      setStarting(false)
    }
  }

  async function handleDelete(run: DreamRunRecord) {
    if (deletingId || clearing || status?.queued_dream_id === run.id) return
    const ok = await confirm({
      title: t('memory.dreamingDeleteConfirmTitle'),
      message: t('memory.dreamingDeleteConfirmMessage'),
      detailLines: [{ label: t('memory.dreamingReviewRun'), value: formatLocalDateTime(run.started_at) }],
      confirmLabel: t('memory.dreamingDelete'),
      tone: 'danger',
    })
    if (!ok) return
    setDeletingId(run.id)
    setError(null)
    setNotice(null)
    try {
      if (!await invoke<boolean>('memory_dreaming_delete', { dreamId: run.id })) return
      if (selectedId === run.id) { setSelectedId(null); setReview(null) }
      setNotice(t('memory.dreamingDeletedSuccess'))
      await refresh()
    } catch (cause) {
      setError(String(cause))
    } finally {
      setDeletingId(null)
    }
  }

  async function handleClearHistory() {
    if (clearing || deletingId || status?.running || history.length === 0) return
    const ok = await confirm({
      title: t('memory.dreamingClearConfirmTitle'),
      message: t('memory.dreamingClearConfirmMessage'),
      confirmLabel: t('memory.dreamingClearHistory'),
      tone: 'danger',
    })
    if (!ok) return
    setClearing(true)
    setError(null)
    setNotice(null)
    try {
      await invoke<number>('memory_dreaming_clear')
      selectSection('overview', null)
      setHistoryPages(1)
      setReview(null)
      setNotice(t('memory.dreamingClearedSuccess'))
      await refresh()
    } catch (cause) {
      setError(String(cause))
    } finally {
      setClearing(false)
    }
  }

  async function handlePause() {
    setError(null)
    try {
      await invoke<boolean>('memory_dreaming_cancel')
      await refresh()
    } catch (cause) {
      setError(String(cause))
    }
  }

  async function handleUndo(run: DreamRunRecord) {
    if (undoingId || run.summary.reversible_count < 1) return
    const ok = await confirm({
      title: t('memory.dreamingUndoConfirmTitle'),
      message: t('memory.dreamingUndoConfirmMessage', { count: run.summary.reversible_count }),
      detailLines: [{ label: t('memory.dreamingReviewRun'), value: formatLocalDateTime(run.started_at) }],
      confirmLabel: t('memory.dreamingUndo'),
      tone: 'danger',
    })
    if (!ok) return
    setUndoingId(run.id)
    setError(null)
    setNotice(null)
    try {
      const undone = await invoke<DreamRunRecord & { restored_now: number }>('memory_dreaming_undo', { dreamId: run.id })
      if (!undone.restored_now) setError(t('memory.dreamingUndoBlocked'))
      else if (!undone.summary.reversible_count) setNotice(t('memory.dreamingUndoSuccess'))
      else setNotice(t('memory.dreamingUndoPartial', {
        restored: undone.restored_now, remaining: undone.summary.reversible_count,
      }))
      await Promise.allSettled(undone.restored_now ? [refresh(), onChanged()] : [refresh()])
    } catch (cause) {
      setError(String(cause))
    } finally {
      setUndoingId(null)
    }
  }

  const reviewingLive = !!reviewId && status?.active_dream_id === reviewId
  useEffect(() => {
    if (!active || !reviewId) return
    let obsolete = false
    const unsubscribe = subscribeDreaming(async (progressOnly) => {
      if (progressOnly && !reviewingLive) return
      try {
        const view = await invoke<DreamReviewView>('memory_dreaming_review_get', { dreamId: reviewId })
        // A refresh started before an apply/skip can finish after its response.
        if (!obsolete) setReview(previous => previous?.id === view.id && previous.updated_at > view.updated_at ? previous : view)
      } catch (cause) {
        if (!obsolete) setError(String(cause))
      } finally {
        if (!obsolete) setReviewLoading(false)
      }
    })
    return () => { obsolete = true; unsubscribe() }
  }, [active, reviewId, reviewRefresh, reviewingLive])

  function selectSection(next: Section, id: string | null = activeRun?.id ?? null) {
    if (reviewWriting) return
    setError(null)
    setNotice(null)
    setSelectedId(id)
    setSection(next)
    if (id !== activeRun?.id) setReview(null)
    if (next === 'pending' || next === 'conflicts' || next === 'processed') {
      setReviewLoading(Boolean(id && (id !== activeRun?.id || !review)))
    }
  }

  function openProposals(run: DreamRunRecord) {
    const target = run.pending_review_count > run.conflicts_count ? 'pending' : run.conflicts_count ? 'conflicts' : 'processed'
    selectSection(target, run.id)
  }

  async function reviewActions(selections: RefinementSelection[], operation: ReviewOperation) {
    const dreamId = reviewId
    if (!dreamId || !review || reviewWriting || activeRun?.id !== dreamId || review.id !== activeRun.refinement_run_id) return
    const actions = new Map(review.actions.map((action) => [action.id, action]))
    const remember = operation === 'reject'
    const replacement = operation === 'replace'
    const skip = operation === 'skip' || remember
    const undo = operation === 'undo'
    const batch = selections.length > 1
    if (!selections.length || selections.length > 200 || ((undo || remember || replacement) && batch)) return
    const items = selections.map((selection) => ({ selection, action: actions.get(selection.action_id) }))
    if (items.some(({ action }) => !action || (batch && action.kind === 'conflict') || action.status !== (undo ? 'applied' : 'pending'))) return
    const archiveCount = items.filter(({ action }) => action?.kind === 'archive').length
    const count = items.length
    setReviewWriting(true)
    setError(null)
    setNotice(null)
    try {
      const title = remember ? t('memory.dreamingReject') : replacement ? t('memory.dreamingReplace')
        : t(undo ? 'memory.dreamingUndoDecision' : skip ? 'memory.dreamingBatchSkip' : batch ? 'memory.dreamingBatchApply' : 'memory.dreamingReviewApplyTitle', { count })
      if ((!skip || batch || remember) && !await confirm({
        title,
        message: remember ? t('memory.dreamingRejectMessage') : replacement ? t('memory.dreamingReplaceMessage')
          : undo ? t('memory.dreamingUndoDecisionMessage') : skip ? t('memory.dreamingSkipConfirm', { count })
          : [t(items[0].action?.kind === 'conflict' ? 'memory.dreamingResolveMessage' : 'memory.dreamingReviewApplyMessage'),
            archiveCount ? t('memory.dreamingArchiveCount', { count: archiveCount }) : ''].filter(Boolean).join('\n'),
        detailLines: [
          { label: t('memory.dreamingReviewRun'), value: formatLocalDateTime(activeRun.started_at) },
          ...items.slice(0, 5).map(({ selection, action }) => ({
            label: t(action!.kind === 'metadata' ? 'memory.dreamingKindMetadata' : `memory.refinementKind_${action!.kind}`),
            value: selection.content ?? action!.content,
          })),
          ...(count > 5 ? [{ label: t('memory.dreamingMoreSelected'), value: String(count - 5) }] : []),
        ],
        confirmLabel: batch || remember || replacement ? title : t(undo ? 'memory.dreamingUndoDecision' : 'memory.dreamingApply'),
        tone: !skip && archiveCount > 0 ? 'danger' : 'default',
      })) return
      const ids = selections.map((item) => item.action_id)
      const next = undo
        ? await invoke<DreamReviewView>('memory_dreaming_review_undo', { dreamId, actionId: ids[0] })
        : skip
          ? await invoke<DreamReviewView>('memory_dreaming_review_skip', { dreamId, actionIds: ids, remember })
          : await invoke<DreamReviewView>('memory_dreaming_review_apply', { dreamId, selections, replacement })
      setReview((previous) => previous?.id === next.id && previous.updated_at <= next.updated_at ? next : previous)
      // The returned list can include an automatic write committed while the
      // confirmation was open. Only this transaction's receipt credits a change.
      const { changed, stale, already_processed: prior } = next.decision
      const done = changed.length
      if (done && undo) setNotice(t('memory.dreamingDecisionUndone'))
      else if (done && remember) setNotice(t('memory.dreamingRejected'))
      else if (done && replacement) setNotice(t('memory.dreamingReplaced'))
      else if (done) setNotice(t(skip ? 'memory.dreamingSkippedCount' : 'memory.dreamingAppliedCount', { count: done }))
      if (done !== count) {
        const unresolved = count - done - prior.length
        const reason = stale.length === 1 && count === 1
          ? next.actions.find((item) => item.id === stale[0])?.message || t('memory.refinementActionStatus_stale')
          : t('memory.dreamingNotProcessed', { count: unresolved })
        setError([prior.length ? t('memory.dreamingAlreadyProcessed', { count: prior.length }) : '',
          unresolved ? reason : ''].filter(Boolean).join(' '))
      }
      await Promise.allSettled(done && !skip ? [refresh(), onChanged()] : [refresh()])
    } catch (cause) { setError(String(cause)) }
    finally { setReviewWriting(false) }
  }

  async function resetFeedback() {
    if (!status || !status.rejection_count || saving || status.running || status.queued_dream_id) return
    const expectedCount = status.rejection_count
    if (!await confirm({ title: t('memory.dreamingResetFeedback'), message: t('memory.dreamingResetMessage', { count: expectedCount }),
      confirmLabel: t('memory.dreamingResetFeedback'), tone: 'danger' })) return
    setSaving(true)
    setError(null)
    setNotice(null)
    try {
      const count = await invoke<number>('memory_dreaming_reset_feedback', { expectedCount })
      setNotice(t('memory.dreamingResetDone', { count }))
      setReviewRefresh((value) => value + 1)
      await refresh()
    } catch (cause) { setError(String(cause)) }
    finally { setSaving(false) }
  }

  async function endJob(dreamId: string) {
    if (ending || status?.running) return
    setEnding(true)
    setError(null)
    try {
      if (!await confirm({ title: t('memory.dreamingEndTitle'), message: t('memory.dreamingEndMessage'), confirmLabel: t('memory.dreamingEnd') })) return
      await invoke<boolean>('memory_dreaming_abandon', { dreamId })
      await refresh()
    } catch (cause) { setError(String(cause)) }
    finally { setEnding(false) }
  }

  const jobId = status?.queued_dream_id
  const queued = history.find((run) => run.id === jobId) ?? (latestRun?.id === jobId ? latestRun : null)
  const retryAt = queued?.summary.retry_at
  const retryWaiting = Boolean(retryAt && Date.parse(retryAt) > clock)
  const retryAttempt = queued?.summary.transient_streak ?? 0
  const autoRetry = queued && (queued.status === 'retry_wait' || (queued.status === 'running' && queued.summary.review_wait === 'retry_wait'))
    && (status?.running || (status?.config.enabled && queued.summary.single_retry_cluster == null))
  const runningSelected = !!status?.running && status.active_dream_id === activeRun?.id
  const runStatus = activeRun ? dreamDisplayStatus(activeRun, status) : 'idle'
  const reviewActive = active && !!activeRun && isDreamReviewActive(activeRun, runStatus)
  const checkpoint = activeRun ? activeRun.summary.queue_pages + activeRun.clusters_reviewed : 0
  const resultsVisible = active && section === 'health' && !!status
  // Drive refreshes from the existing status clock, not from every group.
  // The count belongs to the library; selecting a different run doesn't invalidate it.
  const pendingCount = useDreamingPending(resultsVisible || (active && section === 'overview' && !!status && !status.running),
    `${status?.running}:${latestRun?.id}`, `${reviewRefresh}:${Math.floor(clock / 60_000)}`)
  const reviewRevision = runningSelected ? Math.floor(clock / 15_000) : activeRun?.pending_review_count
  const health = useDreamingReport(resultsVisible, activeRun?.id ?? null, `${reviewRefresh}:${runStatus}:${reviewRevision}`)
  const policyChanged = Boolean(queued && queued.mode !== status?.config.mode)
  const viewingHistorical = Boolean(activeRun && latestRun && activeRun.id !== latestRun.id)
  const showPast = (viewingHistorical || (!!selectedId && !activeRun)) && (section === 'overview' || reviewing || section === 'health')
  const cfg = status?.config
  const messageRun = section === 'overview' ? activeRun : section === 'failures' ? queued : null
  const pause = messageRun && !wasSliceBreak(messageRun) ? messageRun.summary.pause_reason : null
  const showPause = messageRun && pause && !policyChanged && !retryWaiting && !status?.daily_blocked
    && ['paused_user', 'paused_budget', 'paused_provider'].includes(messageRun.status)
  const blocked = starting || saving || reviewWriting || !status || status.running || status.daily_blocked || retryWaiting || policyChanged
  const content = useRef<HTMLDivElement>(null)
  useEffect(() => { content.current?.scrollTo({ top: 0 }) }, [section, selectedId])

  return (
    <section className="flex min-h-0 min-w-0 flex-1 flex-col gap-3">
      <div className="dream-card flex flex-wrap items-center justify-between gap-3 px-4 py-2.5">
        {showPast ? <button type="button" className="dream-btn" disabled={reviewWriting}
          onClick={() => selectSection('overview', null)}>
          <ArrowLeft size={14} aria-hidden="true" />{t('memory.dreamingBackLatest')}
        </button> : cfg && (
          <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2">
            <button type="button" role="switch" aria-checked={cfg.enabled} disabled={saving}
              onClick={() => { void updateConfig({ enabled: !cfg.enabled }) }}
              className="inline-flex min-h-8 items-center gap-2.5 rounded-md pr-1 text-sm font-medium disabled:opacity-50">
              <span className={`relative h-5 w-9 shrink-0 rounded-full border transition-colors ${cfg.enabled ? 'border-transparent bg-[var(--app-accent)]' : 'border-[var(--app-secondary)] bg-[var(--app-layer)]'}`} aria-hidden="true">
                <span className={`absolute left-0.5 top-0.5 size-3.5 rounded-full transition-transform motion-reduce:transition-none ${cfg.enabled ? 'translate-x-4 bg-[var(--app-surface)]' : 'bg-[var(--app-secondary)]'}`} />
              </span>
              {t('memory.dreamingEnable')}
            </button>
            {section !== 'settings' && <>
              <span className="dream-divider-v hidden sm:inline-block" aria-hidden="true" />
              <button type="button" className="dream-badge hover:brightness-95 disabled:opacity-50" data-tone="accent"
                onClick={() => selectSection('settings')} disabled={reviewWriting}>
                <SlidersHorizontal size={11} aria-hidden="true" />
                {t(`memory.dreamingMode_${cfg.mode}`)}
              </button>
            </>}
            {section === 'overview' && !status?.running && pendingCount?.value != null && <span className="dream-badge" data-tone="neutral">
              {t('memory.dreamingPendingCount', { total: pendingCount.value.toLocaleString(i18n.language) })}
            </span>}
          </div>
        )}
        <div className="ml-auto flex flex-wrap items-center gap-2">
          {!showPast && status && <>
            {status.running ? <button type="button" className="dream-btn" onClick={() => { void handlePause() }}>
              <Pause size={14} aria-hidden="true" />{t('memory.dreamingPause')}
            </button> : <>
              {jobId && <button type="button" className="dream-btn" disabled={ending || starting || reviewWriting} onClick={() => { void endJob(jobId) }}>{t('memory.dreamingEnd')}</button>}
              {jobId && cfg?.enabled && queued && ['paused_budget', 'paused_daily', 'yielded_busy', 'retry_wait', 'running'].includes(queued.status) &&
                <button type="button" className="dream-btn" disabled={starting || ending} onClick={() => { void handlePause() }}>{t('memory.dreamingPauseAuto')}</button>}
              <button type="button" className="dream-btn-primary" disabled={blocked || ending} onClick={() => { void handleRunNow() }}>
                {starting ? <Loader2 size={14} className="animate-spin motion-reduce:animate-none" aria-hidden="true" /> : <Play size={14} aria-hidden="true" />}
                {t(starting ? 'memory.dreamingRunning' : jobId ? 'memory.dreamingResume' : 'memory.dreamingRunNow')}
              </button>
            </>}
          </>}
          <button type="button" className="dream-icon-btn" aria-label={t('common.refresh')} title={t('common.refresh')}
            disabled={reviewWriting} onClick={() => { setError(null); setReviewRefresh((value) => value + 1); void refresh() }}>
            <RefreshCw size={15} aria-hidden="true" />
          </button>
        </div>
      </div>
      <nav className="dream-tabs flex shrink-0 flex-nowrap items-center gap-1 overflow-x-auto border-b border-[var(--app-stroke)]" aria-label={t('nav.memoryDreaming')}>
        {sections.map((tab) => {
          if (hideInbox && (tab === 'pending' || tab === 'conflicts')) return null
          const count = tab === 'pending' ? Math.max(0, (activeRun?.pending_review_count ?? 0) - (activeRun?.conflicts_count ?? 0))
            : tab === 'conflicts' ? activeRun?.conflicts_count ?? 0 : null
          const isCurrent = section === tab
          return <button type="button" key={tab} disabled={reviewWriting} aria-current={isCurrent ? 'page' : undefined}
            className={`inline-flex min-h-10 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-t-md px-3 text-sm font-medium transition-colors hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] ${isCurrent ? 'text-[var(--app-accent)]' : 'text-[var(--app-secondary)]'}`}
            onClick={() => selectSection(tab, tab === 'failures' ? jobId ?? null : activeRun?.id ?? null)}>
            {t(`memory.dreamingTab_${tab}`)}
            {count !== null && count > 0 && <span className="dream-badge" data-tone={tab === 'conflicts' ? 'warning' : 'accent'}>{count.toLocaleString(i18n.language)}</span>}
          </button>
        })}
      </nav>
      {notice && <div role="status" className="dream-banner py-2" data-tone="success">
        <CheckCircle2 size={15} aria-hidden="true" className="mt-0.5 shrink-0" />
        <p className="text-xs">{notice}</p>
      </div>}
      {error && <div role="alert" className="dream-banner max-h-24 overflow-auto py-2" data-tone="danger">
        <AlertCircle size={15} aria-hidden="true" className="mt-0.5 shrink-0" />
        <p className="break-words text-xs">{memoryMessage(error, t)}</p>
      </div>}
      <div ref={content} className="min-h-0 flex-1 space-y-4 overflow-y-auto overscroll-contain pr-1 pb-6">
      {!status && !error && <p role="status" className="text-sm text-[var(--app-secondary)]">{t('common.loading')}</p>}
      {!showPast && retryWaiting && retryAt && <div role="status" className="dream-banner" data-tone="info">
        <Clock3 size={15} aria-hidden="true" className="mt-0.5 shrink-0 text-[var(--app-accent)]" />
        <p className="text-xs">
          {autoRetry && retryAttempt > 0 && retryAttempt <= 4
            ? t('memory.reviewRetryAt', { attempt: retryAttempt, time: formatLocalDateTime(retryAt) })
            : t('memory.dreamingRetryAt', { time: formatLocalDateTime(retryAt) })}
        </p>
      </div>}
      {!showPast && policyChanged && queued && <div className="dream-banner" data-tone="warning">
        <AlertTriangle size={15} aria-hidden="true" className="mt-0.5 shrink-0" />
        <p className="text-xs">{t('memory.dreamingPolicyChanged', {
          mode: t(`memory.dreamingMode_${queued.mode}`, { defaultValue: queued.mode }),
        })}</p>
      </div>}
      {showPause && <details className="dream-card-layer group px-3.5 py-2.5 text-xs leading-5 text-[var(--app-secondary)]">
        <summary className="inline-flex w-fit cursor-pointer list-none items-center gap-1.5 rounded font-medium text-[var(--app-accent)] hover:underline">
          <ChevronRight size={13} aria-hidden="true" className="transition-transform group-open:rotate-90" />
          {t('memory.dreamingPauseDetails')}
        </summary>
        <p className="mt-1.5">{messageRun?.status === 'paused_provider' ? t('memory.dreamingProviderPaused') : memoryMessage(pause, t)}</p>
      </details>}
      {messageRun?.summary.error && <div role="alert" className="dream-banner" data-tone="danger">
        <AlertCircle size={15} aria-hidden="true" className="mt-0.5 shrink-0" />
        <p className="break-words text-xs">{memoryMessage(messageRun.summary.error, t)}</p>
      </div>}
      {!showPast && status?.daily_blocked && <DreamBudgetUsage usage={status.daily_usage} limits={status.config.daily_budget}
        pause={queued?.summary.daily_pause} showUsage={section === 'overview' || section === 'settings'} />}
      {section === 'settings' && cfg && status && (
        <div className="max-w-4xl space-y-4 text-sm">
          <section className="dream-card space-y-3 p-5">
            <label className="flex flex-wrap items-center justify-between gap-x-5 gap-y-2 font-semibold">
              <span>{t('memory.dreamingMode')}</span>
              <select value={cfg.mode} disabled={saving} aria-describedby="dream-mode-details"
                onChange={(event) => { void updateConfig({ mode: event.target.value as DreamingMode }) }}>
                {(['review_only', 'safe_auto', 'full_auto'] as const).map((mode) =>
                  <option key={mode} value={mode}>{t(`memory.dreamingMode_${mode}`)}</option>)}
              </select>
            </label>
            <div id="dream-mode-details" className="min-w-0 space-y-2.5 whitespace-normal text-pretty text-xs leading-5 text-[var(--app-secondary)]">
              <p>{t(`memory.dreamingModeRule_${cfg.mode}`)}</p>
              {cfg.mode === 'full_auto' && <div className="dream-banner" data-tone="warning">
                <AlertTriangle size={15} aria-hidden="true" className="mt-0.5 shrink-0" />
                <p className="text-xs">{t('memory.dreamingPermanentWarning')}</p>
              </div>}
            </div>
          </section>
          <section className="dream-card space-y-4 p-5">
            <h2 className="text-sm font-semibold">{t('memory.dreamingSectionTrigger')}</h2>
            <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,11rem),1fr))] gap-3.5">
              {triggerFields.map(([field, label, min, max]) => <label key={field} className="flex min-w-0 flex-col gap-1.5 text-xs font-medium text-[var(--app-secondary)]">
                {t(`memory.${label}`)}
                <input type="number" required min={min} max={max} defaultValue={cfg[field]} key={cfg[field]} disabled={saving}
                  className="dream-input" onBlur={(event) => {
                    const input = event.currentTarget
                    if (!input.validity.valid) { input.reportValidity(); input.value = String(cfg[field]); return }
                    if (input.valueAsNumber !== cfg[field]) void updateConfig({ [field]: input.valueAsNumber })
                  }} />
              </label>)}
            </div>
            <div className="flex flex-wrap items-center gap-3 border-t border-[var(--app-stroke)] pt-4">
              <label className="inline-flex min-h-8 cursor-pointer items-center gap-2 text-sm">
                <input type="checkbox" checked={cfg.quiet_hours_enabled} disabled={saving} className="size-4"
                  onChange={(event) => { void updateConfig({ quiet_hours_enabled: event.target.checked }) }} />
                {t('memory.dreamingQuietHours')}
              </label>
              {cfg.quiet_hours_enabled && <div className="flex flex-wrap items-center gap-2 tabular-nums">
                {(['quiet_start_hour', 'quiet_end_hour'] as const).map((field, index) => <label key={field} className="inline-flex items-center gap-2">
                  {index === 1 && <span aria-hidden="true" className="text-[var(--app-secondary)]">–</span>}
                  <select value={cfg[field]} disabled={saving} aria-label={t(index === 0 ? 'memory.dreamingQuietStart' : 'memory.dreamingQuietEnd')}
                    onChange={(event) => { void updateConfig({ [field]: Number(event.target.value) }) }}>
                    {hours.map((hour) => <option key={hour} value={hour}>{String(hour).padStart(2, '0')}:00</option>)}
                  </select>
                </label>)}
                {cfg.quiet_start_hour >= cfg.quiet_end_hour && <span className="dream-badge" data-tone="neutral">
                  {t(cfg.quiet_start_hour === cfg.quiet_end_hour ? 'memory.dreamingAllDay' : 'memory.dreamingNextDay')}
                </span>}
              </div>}
            </div>
          </section>
          <DreamBudgetEditor key={JSON.stringify(cfg.daily_budget)} limits={cfg.daily_budget} saving={saving}
            showRates={status.daily_blocked && queued?.summary.daily_pause?.reason === 'price'}
            onSave={(daily_budget) => { void updateConfig({ daily_budget }) }} />
          {!status.daily_blocked && <DreamBudgetUsage usage={status.daily_usage} limits={cfg.daily_budget} />}
          {status.rejection_count > 0 && <section className="dream-card flex flex-wrap items-center justify-between gap-3 p-5">
            <div className="space-y-1">
              <h2 className="text-sm font-semibold">{t('memory.dreamingFeedback', { count: status.rejection_count })}</h2>
              {(status.running || jobId) && <p className="text-xs text-[var(--app-secondary)]">{t('memory.dreamingFeedbackHint')}</p>}
            </div>
            <button type="button" className="dream-btn-danger" disabled={saving || status.running || !!jobId}
              onClick={() => { void resetFeedback() }}>{t('memory.dreamingResetFeedback')}</button>
          </section>}
        </div>
      )}

      {section === 'overview' && status && <div className="space-y-4">
        {activeRun ? <DreamingOverview key={activeRun.id} active={active} run={activeRun} status={runStatus}
          checkpoint={checkpoint} reviewActive={reviewActive} historical={viewingHistorical}
          canUndo={!status.running && jobId !== activeRun.id} undoing={undoingId !== null}
          onUndo={() => { void handleUndo(activeRun) }} showInbox={!hideInbox}
          onReview={() => hideInbox ? selectSection('processed', activeRun.id) : openProposals(activeRun)} />
          : <DreamingEmpty>{t('memory.dreamingNoRuns')}</DreamingEmpty>}
        {!showPast && !status.daily_blocked && status.daily_usage.calls > 0 &&
          <DreamBudgetUsage usage={status.daily_usage} limits={status.config.daily_budget} />}
      </div>}
      {section === 'history' && <section className="space-y-3">
        {history.some((item) => item.id !== jobId) && <div className="flex justify-end">
          <button type="button" className="dream-btn-danger" disabled={clearing || !!deletingId || status?.running}
            onClick={() => { void handleClearHistory() }}><Trash2 size={14} aria-hidden="true" />{t('memory.dreamingClearHistory')}</button>
        </div>}
        {status && !history.length && <DreamingEmpty>{t('memory.dreamingNoRuns')}</DreamingEmpty>}
        {history.length > 0 && <ul className="dream-card divide-y divide-[var(--app-stroke)] overflow-hidden">
          {history.map((item) => {
            const itemStatus = dreamDisplayStatus(item, status)
            return <li key={item.id} className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 transition-colors hover:bg-[var(--app-hover)]">
              <div className="min-w-0 flex-1 space-y-1">
                <div className="flex flex-wrap items-center gap-2 text-sm font-medium tabular-nums">
                  <button type="button" className="rounded text-[var(--app-accent)] hover:underline" onClick={() => selectSection('overview', item.id)}>
                    {formatLocalDateTime(item.started_at)}
                  </button>
                  <span className="dream-badge" data-tone={runStatusTone(itemStatus)}>
                    {t(`memory.dreamingStatus_${itemStatus}`, { defaultValue: item.status })}
                  </span>
                </div>
                <p className="text-xs text-[var(--app-secondary)]">{t(`memory.dreamingMode_${item.mode}`, { defaultValue: item.mode })} · {t('memory.dreamingMetricScanned', { total: item.scanned_count.toLocaleString(i18n.language) })}
                  {item.auto_applied_count > 0 && ` · ${t('memory.dreamingMetricAutoApplied', { count: item.auto_applied_count })}`}</p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {item.refinement_run_id && <button type="button" className="dream-btn" onClick={() => openProposals(item)}>
                  {item.pending_review_count ? t('memory.dreamingMetricPending', { count: item.pending_review_count }) : t('memory.dreamingViewProcessed')}
                </button>}
                {jobId !== item.id && <button type="button" className="dream-icon-btn" data-danger="true" disabled={!!deletingId || clearing}
                  title={t('memory.dreamingDelete')} aria-label={t('memory.dreamingDeleteRun', { time: formatLocalDateTime(item.started_at) })}
                  onClick={() => { void handleDelete(item) }}><Trash2 size={15} aria-hidden="true" /></button>}
              </div>
            </li>
          })}
        </ul>}
        {hasOlder && <div className="flex justify-center pt-1">
          <button className="dream-btn" type="button" disabled={loadingHistory || clearing || !!deletingId}
            onClick={() => { setLoadingHistory(true); setHistoryPages((value) => value + 1) }}>
            {t(loadingHistory ? 'common.loading' : 'common.loadMore')}
          </button>
        </div>}
      </section>}
      {section === 'failures' && status && (queued ? <DreamingFailures key={queued.id} job={queued} active={active} disabled={blocked || ending}
        onRetry={(target) => { void handleRunNow(target) }} /> : <DreamingEmpty>{t('memory.dreamingNoFailures')}</DreamingEmpty>)}
      {(reviewing || section === 'health') && history.length > 0 && <div className="dream-card-layer flex flex-wrap items-center justify-between gap-3 px-3.5 py-2 text-xs">
        <label className="flex min-w-0 flex-wrap items-center gap-2.5 font-medium">
          <span className="text-[var(--app-secondary)]">{t('memory.dreamingReviewRun')}</span>
          <select className="max-w-full" disabled={reviewWriting || !history.length} value={activeRun?.id ?? ''}
            onChange={(event) => selectSection(section, event.target.value)}>
            {!activeRun && <option value="">{t('memory.dreamingChooseRun')}</option>}
            {history.map((run) => <option key={run.id} value={run.id}>{formatLocalDateTime(run.started_at)}{run.pending_review_count > 0 ? ` · ${t('memory.dreamingMetricPending', { count: run.pending_review_count })}` : ''}</option>)}
          </select>
        </label>
        {reviewLoading && reviewId && <Loader2 size={15} className="animate-spin text-[var(--app-accent)] motion-reduce:animate-none" aria-label={t('common.loading')} />}
      </div>}
      {resultsVisible && <DreamingHealth selected={activeRun} report={health?.value ?? null} pending={pendingCount?.value ?? null}
        reportError={health?.error ?? null} pendingError={pendingCount?.error ?? null}
        onRetry={() => setReviewRefresh((value) => value + 1)}
        status={runStatus} checkpoint={checkpoint} reviewActive={reviewActive} />}
      {status && reviewing && !reviewId && <DreamingEmpty>
        {t(!activeRun ? 'memory.dreamingNoRuns' : runningSelected ? 'memory.dreamingQueuePlanning' : `memory.dreamingEmpty_${section}`)}
      </DreamingEmpty>}
      {review && review.id === activeRun?.refinement_run_id && <div hidden={!reviewing}>
        <DreamingReview key={review.id} run={review} section={reviewing ? section : 'pending'} busy={reviewWriting}
          undoDisabled={Boolean(status?.running)} onSubmit={(items, operation) => { void reviewActions(items, operation) }} />
      </div>}
      </div>
      {confirmDialog}
    </section>
  )
}
