import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertCircle, AlertTriangle, ChevronRight } from 'lucide-react'
import { formatLocalDateMinute } from '../lib/dateTime'
import type { DreamDailyBudget, DreamDailyUsage, DreamRunSummary } from '../types/memory'

const million = 1_000_000

function budgetTone(used: number, limit: number) {
  if (!limit) return 'accent'
  const ratio = used / limit
  if (ratio >= 1) return 'danger'
  if (ratio >= 0.8) return 'warning'
  return 'accent'
}

export function DreamBudgetUsage({ usage, limits, pause, showUsage = true }: {
  usage: DreamDailyUsage
  limits: DreamDailyBudget
  pause?: DreamRunSummary['daily_pause']
  showUsage?: boolean
}) {
  const { t, i18n } = useTranslation()
  const number = new Intl.NumberFormat(i18n.language)
  const dollars = new Intl.NumberFormat(i18n.language, { style: 'currency', currency: 'USD', maximumFractionDigits: 6 })
  const amount = (micros: number) => dollars.format(micros / million)
  const capped = !!(limits.calls || limits.tokens || limits.cost_micros)
  const reading = (used: string, limit: number, format: (value: number) => string = number.format) =>
    limit ? `${used} / ${format(limit)}` : used
  const cost = usage.unpriced_calls > 0 && usage.unpriced_calls === usage.calls ? '—' : amount(usage.cost_micros)
  const meters = [
    { key: 'calls', label: t('memory.dreamingBudgetCalls', { value: reading(number.format(usage.calls), limits.calls) }), used: usage.calls, limit: limits.calls },
    { key: 'tokens', label: t('memory.dreamingBudgetTokens', { value: reading(number.format(usage.tokens), limits.tokens) }), used: usage.tokens, limit: limits.tokens },
    { key: 'cost', label: t('memory.dreamingBudgetCost', { value: reading(cost, limits.cost_micros, amount) }), used: usage.cost_micros, limit: limits.cost_micros },
  ]
  return <div className="dream-card space-y-3 p-4 text-xs leading-5 text-[var(--app-secondary)]">
    {pause && <div role="status" className="dream-banner" data-tone="warning">
      <AlertTriangle size={15} aria-hidden="true" className="mt-0.5 shrink-0" />
      <p>
        {t(`memory.dreamingBudgetPause_${pause.reason}`, {
          tokens: number.format(pause.required_tokens), amount: pause.required_micros == null ? '—' : amount(pause.required_micros),
        })}{' '}
        {pause.reason !== 'price' && t('memory.dreamingBudgetContinue')}
      </p>
    </div>}
    {showUsage && <>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-sm font-semibold text-[var(--app-text)]">{t('memory.dreamingBudgetToday')}</span>
        <span className="dream-badge" data-tone={capped ? 'neutral' : 'success'}>
          {capped ? t('memory.dreamingBudgetReset', { time: formatLocalDateMinute(usage.reset_at) }) : t('memory.dreamingBudgetUnlimited')}
        </span>
      </div>
      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
        {meters.map((meter) => {
          const pct = meter.limit > 0 ? Math.min(100, Math.round((meter.used / meter.limit) * 100)) : 0
          return <div key={meter.key} className="dream-card-layer flex flex-col justify-between gap-2 px-3.5 py-2.5 tabular-nums">
            <span className="font-medium text-[var(--app-text)]">{meter.label}</span>
            {meter.limit > 0 && <div className="dream-progress" aria-hidden="true">
              <div className="dream-progress-fill" data-tone={budgetTone(meter.used, meter.limit)} style={{ transform: `scaleX(${pct / 100})` }} />
            </div>}
          </div>
        })}
      </div>
      {(usage.unpriced_calls > 0 || usage.estimated_calls > 0) && <div className="space-y-0.5 pt-0.5">
        {usage.unpriced_calls > 0 && <p>{t('memory.dreamingBudgetUnpriced', { count: usage.unpriced_calls })}</p>}
        {usage.estimated_calls > 0 && <p>{t('memory.dreamingBudgetEstimated', { count: usage.estimated_calls })}</p>}
      </div>}
    </>}
  </div>
}

const limitFields = [
  ['calls', 'dreamingDailyCalls', 1, 1_000_000],
  ['tokens', 'dreamingDailyTokens', 1, 1_000_000_000_000],
  ['cost_micros', 'dreamingDailyCost', million, 1_000_000],
] as const
const rateFields = [
  ['input_micros', 'dreamingRateInput', million, 1_000_000],
  ['output_micros', 'dreamingRateOutput', million, 1_000_000],
] as const
const budgetFields = [...limitFields, ...rateFields]

export function DreamBudgetEditor({ limits, saving, showRates, onSave }: {
  limits: DreamDailyBudget
  saving: boolean
  showRates: boolean
  onSave: (limits: DreamDailyBudget) => void
}) {
  const { t } = useTranslation()
  const [invalidRates, setInvalidRates] = useState(false)
  const rates = useRef<HTMLDetailsElement>(null)
  const fieldInput = ([field, label, scale, max]: typeof budgetFields[number]) => (
    <label key={field} className="flex min-w-0 flex-col gap-1.5 text-xs font-medium text-[var(--app-secondary)]">
      {t(`memory.${label}`)}
      <input type="number" name={field} required min={0} max={max} step={1 / scale} defaultValue={limits[field] / scale}
        disabled={saving} onChange={() => setInvalidRates(false)}
        className="dream-input" />
    </label>
  )
  return <form className="dream-card space-y-4 p-5" onSubmit={(event) => {
    event.preventDefault()
    if (saving) return
    const fields = new FormData(event.currentTarget)
    const next = { ...limits }
    for (const [field, , scale] of budgetFields) next[field] = Math.round(Number(fields.get(field)) * scale)
    const mismatch = (next.input_micros === 0) !== (next.output_micros === 0)
    setInvalidRates(mismatch)
    if (mismatch && rates.current) rates.current.open = true
    if (!mismatch) onSave(next)
  }}>
    <div className="space-y-1">
      <h2 className="text-sm font-semibold">{t('memory.dreamingDailyTitle')}</h2>
      <p className="text-xs leading-5 text-[var(--app-secondary)]">{t('memory.dreamingDailyHint')}</p>
    </div>
    <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,11rem),1fr))] gap-3.5">{limitFields.map(fieldInput)}</div>
    <details ref={rates} className="dream-card-layer group px-4 py-3" open={showRates || limits.input_micros > 0 || limits.output_micros > 0}
      onInvalidCapture={() => { if (rates.current) rates.current.open = true }}>
      <summary className="inline-flex w-fit cursor-pointer list-none items-center gap-1.5 rounded text-sm font-medium text-[var(--app-accent)] hover:underline">
        <ChevronRight size={14} aria-hidden="true" className="transition-transform group-open:rotate-90" />
        {t('memory.dreamingCustomRates')}
      </summary>
      <p className="mt-2 mb-3 text-xs leading-5 text-[var(--app-secondary)]">{t('memory.dreamingRateHint')}</p>
      <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,12rem),1fr))] gap-3.5">{rateFields.map(fieldInput)}</div>
    </details>
    {invalidRates && <div role="alert" className="dream-banner" data-tone="danger">
      <AlertCircle size={15} aria-hidden="true" className="mt-0.5 shrink-0" />
      <p className="text-xs">{t('memory.dreamingRateInvalid')}</p>
    </div>}
    <div className="flex justify-end border-t border-[var(--app-stroke)] pt-3">
      <button className="dream-btn-primary" type="submit" disabled={saving}>{t('memory.dreamingBudgetSave')}</button>
    </div>
  </form>
}
