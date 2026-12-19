import { useTranslation } from 'react-i18next'
import { AlertCircle, ChevronRight } from 'lucide-react'
import type { DreamHealth, DreamRecallSample, DreamRunRecord } from '../types/memory'
import { DreamingActivity, DreamingScene } from './DreamingScene'

function Readings({ title, rows, card = true }: { title: string; rows: [string, string][]; card?: boolean }) {
  return <section className={card ? 'dream-card space-y-2 p-4' : 'space-y-1.5'}>
    <h2 className="text-sm font-semibold">{title}</h2>
    <dl className="divide-y divide-[var(--app-stroke)]">
      {rows.map(([label, value]) => <div key={label} className="flex flex-wrap items-baseline justify-between gap-x-5 gap-y-1 py-2">
        <dt className="text-[var(--app-secondary)]">{label}</dt>
        <dd className="ml-auto text-right font-medium tabular-nums">{value}</dd>
      </div>)}
    </dl>
  </section>
}

export function DreamingHealth({ selected, report, pending, reportError, pendingError, onRetry, status, checkpoint, reviewActive }: {
  selected: DreamRunRecord | null
  report: DreamHealth | null
  pending: number | null
  reportError: string | null
  pendingError: string | null
  onRetry: () => void
  reviewActive: boolean
  status: string
  checkpoint: number
}) {
  const { t, i18n } = useTranslation()
  const error = reportError ?? pendingError
  const failure = error && <div className="dream-banner items-center justify-between gap-3" data-tone="danger">
    <div className="flex min-w-0 items-center gap-2.5">
      <AlertCircle size={15} aria-hidden="true" className="shrink-0" />
      <p role="alert" className="text-xs">{t(!reportError ? 'memory.dreamHealthCountError' : report ? 'memory.dreamHealthRunError' : 'memory.dreamHealthError')}</p>
    </div>
    <button type="button" className="dream-btn shrink-0" onClick={onRetry}>{t('common.retry')}</button>
  </div>

  const language = i18n.language
  const number = new Intl.NumberFormat(language, { maximumFractionDigits: 2 })
  const percent = new Intl.NumberFormat(language, { style: 'percent', maximumFractionDigits: 1 })
  const usd = new Intl.NumberFormat(language, { style: 'currency', currency: 'USD', maximumFractionDigits: 6 })
  const ratio = (part: number, total: number) => total
    ? `${percent.format(part / total)} (${number.format(part)} / ${number.format(total)})` : '—'
  const bytes = (value: number) => {
    const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB']
    let unit = 0
    while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit++ }
    return `${number.format(value)} ${units[unit]}`
  }
  const run = report?.run
  const waiting = !report && !reportError
  const backlog = pending ?? report?.pending_l1
  const comparison = run?.recall
  const cells = (sample: DreamRecallSample) => [number.format(sample.requests), ratio(sample.nonempty, sample.requests),
    sample.requests ? number.format(sample.results / sample.requests) : '—']
  const before = comparison && cells(comparison.before)
  const after = comparison && cells(comparison.after)
  const note = 'text-xs leading-5 text-[var(--app-secondary)]'

  return <div className="space-y-4 text-sm">
    <DreamingScene status={selected ? status : 'idle'} checkpoint={checkpoint} reviewActive={reviewActive}>
      <div aria-busy={waiting} className="space-y-3">
        <h2 className="text-sm font-semibold">{t('memory.dreamHealthLibrary')}</h2>
        <dl className="grid grid-cols-1 gap-x-6 gap-y-2.5 sm:grid-cols-2">
          {([
            [t('memory.dreamHealthLive'), report ? number.format(report.live_l1) : '—'],
            [t('memory.dreamHealthPending'), backlog != null ? number.format(backlog) : pendingError ? '—' : t('memory.dreamHealthCounting')],
            [t('memory.dreamHealthActions'), report ? number.format(report.pending_actions) : '—'],
            [t('memory.dreamHealthReplacements'), report ? number.format(report.active_replacements) : '—'],
          ] as const).map(([label, value]) => <div key={label} className="space-y-0.5">
            <dt className="text-xs text-[var(--app-secondary)]">{label}</dt>
            <dd className="text-lg font-semibold leading-tight tabular-nums">{value}</dd>
          </div>)}
        </dl>
      </div>
    </DreamingScene>
    {selected && <div className="dream-card-layer flex flex-wrap items-center gap-x-5 gap-y-1 px-4 py-2.5 text-xs text-[var(--app-secondary)] tabular-nums">
      <span className="font-medium text-[var(--app-text)]">{t('memory.dreamHealthProgress', {
        scanned: number.format(selected.scanned_count), reviewed: number.format(selected.clusters_reviewed),
      })}</span>
      <span>{t('memory.dreamingMetricAutoApplied', { count: selected.auto_applied_count })}</span>
      {!run && <span>{t('memory.dreamingMetricCalls', { count: selected.llm_calls })}</span>}
    </div>}
    {failure}
    {waiting && <p className={`${note} inline-flex items-center gap-2`} role="status">{t('common.loading')}<DreamingActivity /></p>}
    {!selected && !waiting && !reportError && <p className={note}>{t('memory.dreamHealthSelect')}</p>}
    {run && <>
      <div className="dream-results">
        <Readings title={t('memory.dreamHealthRun')} rows={[
          [t('memory.dreamHealthLocalOnly'), run.local_only == null ? '—' : ratio(run.local_only, run.scanned)],
          [t('memory.dreamHealthSkipped'), ratio(run.skipped_clean, run.scanned)],
          [t('memory.dreamHealthLocal'), run.local_clusters == null ? '—' : ratio(run.local_clusters, run.clusters)],
          [t('memory.dreamHealthReduced'), number.format(run.reduced_l1)],
          [t('memory.dreamHealthPurged'), run.purged_bytes == null || !run.purged ? number.format(run.purged)
            : `${number.format(run.purged)} · ${bytes(run.purged_bytes)}`],
          [t('memory.dreamHealthAccepted'), ratio(run.accepted, run.decisions)],
          [t('memory.dreamHealthReverted'), ratio(run.reverted, run.automatic)],
        ]} />
        <div className="dream-card flex flex-col justify-between gap-2 p-4">
          <Readings card={false} title={t('memory.dreamHealthResources')} rows={[
            [t('memory.dreamHealthCalls'), number.format(run.calls)],
            [t('memory.dreamHealthTokens'), run.tokens == null ? '—' : number.format(run.tokens)],
            [t('memory.dreamHealthCost'), run.cost_micros == null ? '—' : usd.format(run.cost_micros / 1_000_000)],
            [t('memory.dreamHealthPerK'), run.cost_micros == null || !run.scanned ? '—' : usd.format(run.cost_micros / 1000 / run.scanned)],
          ]} />
          {run.estimated_calls > 0 && <p className={note}>{t('memory.dreamingBudgetEstimated', { count: run.estimated_calls })}</p>}
        </div>
      </div>
      <section className="dream-card space-y-3 p-4">
        <div className="flex flex-wrap items-baseline justify-between gap-2">
          <h2 className="text-sm font-semibold">{t('memory.dreamHealthRecall')}</h2>
          {comparison && <p className={note}>{t('memory.dreamHealthWindow', { minutes: number.format(comparison.seconds / 60) })}</p>}
        </div>
        {comparison && before && after ? <>
          <div className="overflow-x-auto rounded-md border border-[var(--app-stroke)]">
            <table className="w-full text-right tabular-nums" aria-label={t('memory.dreamHealthRecall')}>
              <thead><tr className="text-[var(--app-secondary)]">
                <th scope="col" className="px-3 py-2 text-left font-medium">{t('memory.dreamHealthMeasure')}</th>
                <th scope="col" className="px-3 py-2 font-medium">{t('memory.dreamHealthBefore')}</th>
                <th scope="col" className="px-3 py-2 font-medium">{t('memory.dreamHealthAfter')}</th>
              </tr></thead>
              <tbody>{['Requests', 'Nonempty', 'Average'].map((key, index) => <tr key={key} className="border-t border-[var(--app-stroke)]">
                <th scope="row" className="px-3 py-2 text-left font-normal">{t(`memory.dreamHealth${key}`)}</th>
                <td className="px-3 py-2">{before[index]}</td><td className="px-3 py-2">{after[index]}</td>
              </tr>)}</tbody>
            </table>
          </div>
          <p className={note}>{t(!comparison.before.requests || !comparison.after.requests
            ? 'memory.dreamHealthMissingSample' : 'memory.dreamHealthRecallNote')}</p>
        </> : <p className={note}>{t('memory.dreamHealthNoWindow')}</p>}
      </section>
      <details className={`${note} dream-card-layer group px-4 py-3`}>
        <summary className="inline-flex w-fit cursor-pointer list-none items-center gap-1.5 rounded font-medium text-[var(--app-accent)] hover:underline">
          <ChevronRight size={14} aria-hidden="true" className="transition-transform group-open:rotate-90" />
          {t('memory.dreamHealthDefinitions')}
        </summary>
        <p className="mt-2 max-w-prose">{t('memory.dreamHealthDecisionNote')}</p>
        <p className="mt-1 max-w-prose">{t('memory.dreamHealthCostNote')}</p>
      </details>
    </>}
  </div>
}
