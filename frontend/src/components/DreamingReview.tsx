import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, ChevronLeft, ChevronRight, RotateCcw } from 'lucide-react'
import { formatLocalDateTime as formatTime } from '../lib/dateTime'
import { sourceLabel } from './ConversationDialog'
import { memoryMessage, reviewExplanation } from '../lib/memoryMessages'
import { DreamingEmpty } from './DreamingScene'
import type { DreamReviewView, RefinementAction, RefinementSelection } from '../types/memory'

export type ReviewOperation = 'apply' | 'skip' | 'undo' | 'replace' | 'reject'
type ReviewSection = 'pending' | 'conflicts' | 'processed'
type Draft = { source: string; content: string; edited?: boolean }
const PAGE_SIZE = 8
const LIMIT = 200
const kinds = ['rewrite', 'merge', 'metadata', 'archive'] as const
const durabilityKeys: Record<string, string> = {
  session: 'memory.durabilitySession', short_term: 'memory.durabilityShortTerm', long_term: 'memory.durabilityLongTerm',
}
const states = ['applied', 'kept', 'skipped', 'stale', 'reverted', 'deleted'] as const

function kindTone(kind: RefinementAction['kind']) {
  if (kind === 'conflict' || kind === 'archive') return 'warning'
  if (kind === 'merge' || kind === 'rewrite') return 'accent'
  return 'neutral'
}

function stateTone(status: RefinementAction['status']) {
  if (status === 'applied') return 'success'
  if (status === 'deleted') return 'danger'
  if (status === 'stale' || status === 'reverted') return 'warning'
  return 'neutral'
}

export function DreamingReview({ run, section, busy, undoDisabled, onSubmit }: {
  run: DreamReviewView
  section: ReviewSection
  busy: boolean
  undoDisabled: boolean
  onSubmit: (selections: RefinementSelection[], operation: ReviewOperation) => void
}) {
  const { t } = useTranslation()
  const [pages, setPages] = useState({ pending: 0, conflicts: 0, processed: 0 })
  const [kind, setKind] = useState('all')
  const [status, setStatus] = useState('all')
  const [selected, setSelected] = useState<Set<string>>(() => new Set())
  const [drafts, setDrafts] = useState<Record<string, Draft>>({})
  const manual = new Set(run.manual_action_ids)
  const rejected = new Set(run.rejected_action_ids)
  const replacements = new Set(run.replacement_action_ids)
  const pending = section === 'pending'
  const processed = section === 'processed'
  const items = run.actions.filter((action) => {
    if (processed) return action.status !== 'pending' && (status === 'all' || action.status === status
      || (status === 'manual' && action.status === 'applied' && manual.has(action.id)))
    if (action.status !== 'pending') return false
    if (section === 'conflicts') return action.kind === 'conflict'
    return action.kind !== 'conflict' && (kind === 'all' || action.kind === kind)
  })
  const count = Math.max(1, Math.ceil(items.length / PAGE_SIZE))
  const current = Math.min(pages[section], count - 1)
  const pageItems = items.slice(current * PAGE_SIZE, (current + 1) * PAGE_SIZE)
  const chosen = pending ? items.filter((item) => selected.has(item.id)) : []
  const pageSelected = pageItems.length > 0 && pageItems.every((item) => selected.has(item.id))
  const go = (page: number) => setPages((previous) => ({ ...previous, [section]: page }))

  function toggle(ids: string[], checked: boolean) {
    const next = new Set(chosen.map((item) => item.id))
    for (const id of ids) {
      if (!checked) next.delete(id)
      else if (next.size < LIMIT) next.add(id)
    }
    setSelected(next)
  }

  function draftFor(action: RefinementAction): Draft {
    return drafts[action.id] ?? { source: '', content: action.content }
  }

  function selectionFor(action: RefinementAction): RefinementSelection {
    const draft = draftFor(action)
    const editable = action.kind === 'conflict' || action.kind === 'merge' || action.kind === 'rewrite'
    return { action_id: action.id, content: editable ? draft.content.trim() : undefined,
      conflict_source_id: action.kind === 'conflict' ? draft.source : undefined }
  }

  function kindLabel(value: RefinementAction['kind']) {
    return t(value === 'metadata' ? 'memory.dreamingKindMetadata' : `memory.refinementKind_${value}`)
  }

  function metadata(item: Pick<RefinementAction, 'memory_type' | 'durability'>) {
    const type = t(`memory.type.${item.memory_type}`, { defaultValue: item.memory_type })
    const duration = durabilityKeys[item.durability]
    return [type, duration ? t(duration) : item.durability].filter(Boolean).join(' · ')
  }

  function valid(action: RefinementAction) {
    const selection = selectionFor(action)
    return selection.content !== '' && (action.kind !== 'conflict' || action.originals.some((m) => m.id === selection.conflict_source_id))
  }

  return <section className="min-w-0 space-y-3">
    {(pending || processed || count > 1) && <div className="dream-card flex flex-wrap items-center gap-2.5 px-3.5 py-2.5 text-xs">
      {pending && <select className="max-w-full" aria-label={t('memory.dreamingKindFilter')} value={kind} disabled={busy}
        onChange={(event) => { setKind(event.target.value); setSelected(new Set()); go(0) }}>
        <option value="all">{t('memory.dreamingAllKinds')}</option>
        {kinds.map((value) => <option key={value} value={value}>{kindLabel(value)}</option>)}
      </select>}
      {processed && <select className="max-w-full" aria-label={t('memory.dreamingStateFilter')} value={status} disabled={busy}
        onChange={(event) => { setStatus(event.target.value); go(0) }}>
        <option value="all">{t('memory.dreamingAllStates')}</option>
        {manual.size > 0 && <option value="manual">{t('memory.dreamingManualOnly')}</option>}
        {states.map((value) => <option key={value} value={value}>{t(`memory.refinementActionStatus_${value}`)}</option>)}
      </select>}
      {pending && items.length > 0 && <>
        <label className="inline-flex min-h-8 cursor-pointer items-center gap-2 px-1"><input type="checkbox" checked={pageSelected}
          disabled={busy || (!pageSelected && chosen.length >= LIMIT)} onChange={(event) => toggle(pageItems.map((item) => item.id), event.target.checked)} />
          {t('memory.dreamingSelectPage')}</label>
        {chosen.length > 0 && <>
          <span className="dream-badge" data-tone="accent" role="status">{t('memory.dreamingSelectedCount', { count: chosen.length, limit: LIMIT })}</span>
          <button type="button" className="dream-btn-primary" disabled={busy || !chosen.every(valid)}
            onClick={() => onSubmit(chosen.map(selectionFor), 'apply')}><Check size={14} aria-hidden="true" />{t('memory.dreamingBatchApply', { count: chosen.length })}</button>
          <button type="button" className="dream-btn" disabled={busy}
            onClick={() => onSubmit(chosen.map((item) => ({ action_id: item.id })), 'skip')}>{t('memory.dreamingBatchSkip', { count: chosen.length })}</button>
          <button type="button" className="dream-btn-ghost" disabled={busy}
            onClick={() => setSelected(new Set())}>{t('memory.refinementClearSelection')}</button>
        </>}
      </>}
      {count > 1 && <div className="ml-auto flex items-center gap-1.5 tabular-nums">
        <button className="dream-icon-btn border border-[var(--app-control-stroke)]" type="button" disabled={busy || current === 0} onClick={() => go(current - 1)} aria-label={t('memory.dreamingReviewPrev')}><ChevronLeft size={14} aria-hidden="true" /></button>
        <span className="min-w-12 text-center font-medium">{current + 1} / {count}</span>
        <button className="dream-icon-btn border border-[var(--app-control-stroke)]" type="button" disabled={busy || current + 1 === count} onClick={() => go(current + 1)} aria-label={t('memory.dreamingReviewNext')}><ChevronRight size={14} aria-hidden="true" /></button>
      </div>}
    </div>}
    {!items.length && <DreamingEmpty>{t(`memory.dreamingEmpty_${section}`)}</DreamingEmpty>}
    <div className="space-y-3">
      {pageItems.map((action, index) => {
        const number = current * PAGE_SIZE + index + 1
        const conflict = action.kind === 'conflict'
        const editable = !processed && (conflict || action.kind === 'merge' || action.kind === 'rewrite')
        const draft = draftFor(action)
        const dated = conflict && action.originals.length > 1 && action.originals.every((m) => m.event_time && Number.isFinite(Date.parse(m.event_time)))
        const selectedSource = conflict && !processed ? action.originals.find((item) => item.id === draft.source) : undefined
        const basis = selectedSource?.event_time
        // Millisecond ties and time-zone offsets are checked precisely in the transaction.
        const latest = basis && action.originals.every((m) => m.event_time && Date.parse(m.event_time) <= Date.parse(basis))
        const changeDraft = (next: Draft) => setDrafts((previous) => ({ ...previous, [action.id]: next }))
        const checked = selected.has(action.id)
        const local = action.id.startsWith('local:')
        const appliedLabel = manual.has(action.id)
          ? replacements.has(action.id) ? 'memory.dreamingReplaced' : 'memory.dreamingManualOnly'
          : conflict ? 'memory.dreamingAutoReplaced' : 'memory.dreamingAutomatic'
        const statusKey = action.status === 'applied' ? appliedLabel
          : rejected.has(action.id) ? 'memory.dreamingRejected' : `memory.refinementActionStatus_${action.status}`
        const explain = (text: string) => reviewExplanation(text, action.originals, t)
        const evidence = local ? [] : action.evidence.filter((text) => !action.originals.some((item) => item.id === text.trim()))
        const reason = local ? t(`memory.dreamingReason_${action.id.split(':')[1]}`, { defaultValue: action.reason }) : explain(action.reason)
        return <article key={action.id}
          className={`dream-card min-w-0 space-y-3 p-4 text-sm [overflow-wrap:anywhere] transition-colors ${checked ? 'border-[var(--app-accent)]' : ''}`}>
          <div className="flex flex-wrap items-center gap-2">
            {pending && <input className="size-4 shrink-0" type="checkbox" checked={checked} disabled={busy || (!checked && chosen.length >= LIMIT)}
              aria-label={t('memory.refinementSelectAction', { number, kind: kindLabel(action.kind) })}
              onChange={(event) => toggle([action.id], event.target.checked)} />}
            <h3 className="font-semibold">{t('memory.refinementActionTitle', { number, kind: kindLabel(action.kind) })}</h3>
            <span className="dream-badge" data-tone={kindTone(action.kind)}>{kindLabel(action.kind)}</span>
            {processed && <span className="dream-badge" data-tone={rejected.has(action.id) ? 'neutral' : stateTone(action.status)}>{t(statusKey)}</span>}
            {(!conflict || selectedSource || processed) && <span className="ml-auto text-xs text-[var(--app-secondary)]">{metadata(selectedSource || action)}</span>}
          </div>
          <details className="dream-card-layer group px-3.5 py-2.5" open={conflict && !processed}>
            <summary className="inline-flex cursor-pointer list-none items-center gap-1.5 text-xs font-medium text-[var(--app-accent)] hover:underline">
              <ChevronRight size={13} aria-hidden="true" className="transition-transform group-open:rotate-90" />
              {t('memory.refinementOriginals', { count: action.originals.length })}
            </summary>
            <div className="mt-2.5 divide-y divide-[var(--app-stroke)]">
              {action.originals.map((item, position) => <div className="space-y-1.5 py-2.5 first:pt-0 last:pb-0" key={item.id}>
                <p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-[var(--app-secondary)] tabular-nums">
                  <span className="dream-badge" data-tone="neutral">{position + 1}</span>
                  <span className="font-medium text-[var(--app-text)]">{sourceLabel(item.source)}</span>
                  <span>{formatTime(item.event_time || item.updated_at)}</span>
                  <span>· {metadata(item)}</span>
                </p>
                <p className="whitespace-pre-wrap leading-6">{item.memory}</p>
                {item.source_excerpt && <details className="pt-0.5"><summary className="cursor-pointer text-xs text-[var(--app-accent)] hover:underline">{t('memory.refinementEvidence')}</summary>
                  <p className="mt-1.5 max-h-48 overflow-y-auto whitespace-pre-wrap rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] p-2.5 text-xs leading-5">{item.source_excerpt}</p></details>}
              </div>)}
            </div>
            {evidence.map((text, i) => <p key={i} className="mt-2 whitespace-pre-wrap border-t border-[var(--app-stroke)] pt-2 text-xs text-[var(--app-secondary)]">{explain(text)}</p>)}
            {processed && reason && <p className="mt-2 border-t border-[var(--app-stroke)] pt-2 text-xs leading-5 text-[var(--app-secondary)]">{reason}</p>}
            {processed && action.message && !['reverted', 'deleted'].includes(action.status) &&
              <p className="mt-2 text-xs text-[var(--app-secondary)]">{memoryMessage(explain(action.message), t)}</p>}
          </details>
          {!processed && reason && <p className="whitespace-pre-wrap rounded-md bg-[var(--app-layer)] px-3 py-2 text-xs leading-5 text-[var(--app-secondary)]">{reason}</p>}
          {conflict && !processed && <label className="flex flex-col gap-1.5 text-xs font-medium">{t('memory.dreamingConflictSource')}
            <select value={draft.source} className="min-w-0 max-w-full" disabled={busy} onChange={(event) => {
              const source = event.target.value
              const choice = action.originals.find((item) => item.id === source)
              changeDraft(draft.edited ? { ...draft, source }
                : { source, content: source === action.recommended_source_id ? action.content : choice?.memory ?? action.content })
            }}>
              <option value="">{t('memory.dreamingConflictChoose')}</option>
              {action.originals.map((item, i) => <option key={item.id} value={item.id}>
                {i + 1} · {sourceLabel(item.source)} · {formatTime(item.event_time || item.updated_at)}{item.id === action.recommended_source_id ? ` · ${t('memory.dreamingRecommended')}` : ''}
              </option>)}
            </select>
          </label>}
          {action.status === 'kept' ? <p className="rounded-md bg-[var(--app-layer)] px-3 py-2 text-sm leading-6 text-[var(--app-secondary)]">
            {t(conflict ? 'memory.dreamingKeptConflict' : 'memory.dreamingKeptOriginals')}
          </p> : editable ? <label className="flex flex-col gap-1.5 text-xs font-medium">{t('memory.dreamingReviewContent')}
            <textarea rows={3} className="min-h-22 rounded-md border border-[var(--app-control-stroke)] border-b-[var(--app-control-bottom)] bg-[var(--app-layer)] p-2.5 text-sm font-normal leading-6 text-[var(--app-text)] disabled:opacity-50" disabled={busy} maxLength={8000}
              value={draft.content} onChange={(event) => changeDraft({ ...draft, content: event.target.value, edited: true })} />
          </label> : <p className="whitespace-pre-wrap rounded-md bg-[var(--app-layer)] px-3 py-2 leading-6">{action.content}</p>}
          {!processed && action.message && <p className="text-xs text-[var(--app-secondary)]">{memoryMessage(explain(action.message), t)}</p>}
          {dated && draft.source && !latest && !processed && <p className="text-xs text-[var(--app-secondary)]">{t('memory.dreamingReplaceHint')}</p>}
          {!processed && <div className="flex flex-wrap items-center gap-2 border-t border-[var(--app-stroke)] pt-3">
            <button type="button" className={chosen.length ? 'dream-btn' : 'dream-btn-primary'} disabled={busy || !valid(action)} onClick={() => onSubmit([selectionFor(action)], 'apply')}>
              {t(conflict ? 'memory.dreamingResolve' : 'memory.dreamingApply')}
            </button>
            {dated && <button type="button" className="dream-btn" disabled={busy || !valid(action) || !latest}
              onClick={() => onSubmit([selectionFor(action)], 'replace')}>{t('memory.dreamingReplace')}</button>}
            <button type="button" className="dream-btn" disabled={busy} onClick={() => onSubmit([{ action_id: action.id }], 'skip')}>
              {t(conflict ? 'memory.dreamingKeepAll' : 'memory.dreamingSkip')}
            </button>
            <button type="button" className="dream-btn-ghost ml-auto" disabled={busy}
              onClick={() => onSubmit([{ action_id: action.id }], 'reject')}>{t('memory.dreamingReject')}</button>
          </div>}
          {processed && action.status === 'applied' && manual.has(action.id) && <div className="border-t border-[var(--app-stroke)] pt-3">
            <button type="button" className="dream-btn" disabled={busy || undoDisabled}
              onClick={() => onSubmit([{ action_id: action.id }], 'undo')}><RotateCcw size={14} aria-hidden="true" />{t('memory.dreamingUndoDecision')}</button>
          </div>}
        </article>
      })}
    </div>
  </section>
}
