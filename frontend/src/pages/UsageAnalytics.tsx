import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { listen } from '@tauri-apps/api/event'
import {
  Activity, BarChart3, CalendarDays, Database, FileClock,
  Calculator, Gauge, Grid3X3, RefreshCw, SlidersHorizontal, Sparkles, Zap,
} from 'lucide-react'
import { useTelemetryFields } from '../store/telemetryStore'
import { useVisiblePolling } from '../hooks/useVisiblePolling'
import { useTheme, type Theme } from '../theme'
import { ErrorRecovery } from '../components/ErrorRecovery'
import type { TelemetryUsageAnalytics, TelemetryUsageBucket, TelemetryUsageCostGroup, TelemetryUsageHeatCell, TelemetryUsageRecord } from '../types/telemetry'
import { intlLocale, getLanguage } from '../i18n'
import { loadUsagePricing, saveUsageRate, type PricingRule } from '../lib/usagePricing'

type RangeKey = 'today' | '7d' | '30d' | 'all'
type TabKey = 'trend' | 'records'

// ── 用量色阶与图表配色 ──────────────────────────────────
// 经典明暗主题沿用 GitHub 绿色色阶与蓝/紫/绿趋势线；
// 蜜蜂主题（hive-light / hive-dark）切换为暖蜂蜜色阶与植物蜜源配色。
interface UsagePalette {
  heatLevels: readonly [string, string, string, string]
  calendarEmpty: string
  heatmapEmpty: string
  input: string
  output: string
  cache: string
  crosshair: string
  verifiedText: string
}

const USAGE_PALETTES: Record<Theme, UsagePalette> = {
  light: {
    heatLevels: ['#9be9a8', '#40c463', '#30a14e', '#216e39'],
    calendarEmpty: '#ebedf0',
    heatmapEmpty: '#ffffff',
    input: '#3b82f6',
    output: '#8b5cf6',
    cache: '#10b981',
    crosshair: '#94a3b8',
    verifiedText: '#059669',
  },
  dark: {
    heatLevels: ['#0e4429', '#006d32', '#26a641', '#39d353'],
    calendarEmpty: '#161b22',
    heatmapEmpty: '#161b22',
    input: '#3b82f6',
    output: '#8b5cf6',
    cache: '#10b981',
    crosshair: '#94a3b8',
    verifiedText: '#34d399',
  },
  'hive-light': {
    heatLevels: ['#fde68a', '#f5b83d', '#d97706', '#92400e'],
    calendarEmpty: '#efe7d8',
    heatmapEmpty: '#fffdf9',
    input: '#d97706',
    output: '#84599c',
    cache: '#458569',
    crosshair: '#a59279',
    verifiedText: '#3c7a5f',
  },
  'hive-dark': {
    heatLevels: ['#4a3210', '#85520e', '#d98a16', '#fbbf24'],
    calendarEmpty: '#2a2115',
    heatmapEmpty: '#161009',
    input: '#f59e0b',
    output: '#c095db',
    cache: '#63b891',
    crosshair: '#7f6d56',
    verifiedText: '#6bc29a',
  },
}

/** 非零值的四分位作为 1–4 级门槛：个别极端值不会把其余日子压成最浅色。 */
function heatThresholds(values: number[]): readonly [number, number, number] | null {
  const positive = values.filter(value => value > 0).sort((a, b) => a - b)
  if (!positive.length) return null
  const pick = (ratio: number) => positive[Math.min(positive.length - 1, Math.floor(ratio * positive.length))]
  return [pick(0.25), pick(0.5), pick(0.75)] as const
}

function heatLevel(value: number, thresholds: readonly [number, number, number] | null): 0 | 1 | 2 | 3 | 4 {
  if (!thresholds || value <= 0) return 0
  if (value <= thresholds[0]) return 1
  if (value <= thresholds[1]) return 2
  if (value <= thresholds[2]) return 3
  return 4
}

function pricingKey(group: Pick<TelemetryUsageCostGroup, 'source' | 'model'>) {
  return `${group.source}\u0000${group.model ?? ''}`
}

function groupCost(group: TelemetryUsageCostGroup, rule?: PricingRule): number | null {
  if (!rule || (rule.input === 0 && rule.output === 0 && rule.cache === 0)) return null
  const uncachedInput = Math.max(0, group.input_tokens - group.cached_tokens)
  return (uncachedInput * rule.input + group.output_tokens * rule.output + group.cached_tokens * rule.cache) / 1_000_000
}

const RANGE_LABEL_KEYS: Record<RangeKey, string> = {
  today: 'memory.usage.rangeToday',
  '7d': 'memory.usage.range7d',
  '30d': 'memory.usage.range30d',
  all: 'memory.usage.rangeAll',
}

function amount(value: number) { return new Intl.NumberFormat(intlLocale()).format(value) }

function compactAmount(value: number) {
  const lang = getLanguage()
  if (lang === 'en') {
    if (value >= 1_000_000_000) return `${(value / 1_000_000_000).toFixed(2)}B`
    if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(value >= 10_000_000 ? 1 : 2)}M`
    return amount(value)
  }
  if (value >= 100_000_000) return `${(value / 100_000_000).toFixed(2)} 亿`
  if (value >= 10_000) return `${(value / 10_000).toFixed(value >= 1_000_000 ? 1 : 0)} 万`
  return amount(value)
}

function sourceLabel(source: string) {
  return ({ codex: 'Codex', claude: 'Claude Code', qoder: 'Qoder', workbuddy: 'WorkBuddy', minimax: 'MiniMax Code', kimi: 'Kimi', copilot: 'GitHub Copilot', zcode: 'ZCode', dsh: 'DeepSeek Harness', gemini: 'Gemini CLI', antigravity: 'Antigravity', opencode: 'OpenCode', openclaw: 'OpenClaw', pi: 'Pi', grokbuild: 'Grok Build' } as Record<string, string>)[source] ?? source
}

function parseTime(value: string) {
  return new Date(value.trim().replace(/(\.\d{3})\d+(?=(Z|[+-]\d{2}:\d{2})$)/, '$1'))
}

function displayTime(value: string) {
  const date = parseTime(value)
  return Number.isNaN(date.getTime()) ? value : new Intl.DateTimeFormat(intlLocale(), { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hour12: false }).format(date)
}

function tokenTotal(event: TelemetryUsageRecord) { return event.input_tokens + event.output_tokens }

function boundsFor(range: RangeKey, now = new Date()) {
  if (range === 'all') return { bucket: 'day' as const }
  const tomorrow = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1)
  // Use the local calendar so Monday stays at local midnight across DST/month/year boundaries.
  const daysBack = range === 'today' ? 0 : range === '7d' ? (now.getDay() + 6) % 7 : 29
  const start = new Date(now.getFullYear(), now.getMonth(), now.getDate() - daysBack)
  return { startAt: start.toISOString(), endAt: (range === '7d' ? now : tomorrow).toISOString(), bucket: range === 'today' ? 'hour' as const : 'day' as const }
}

function bucketLabel(bucket: TelemetryUsageBucket, range: RangeKey) {
  if (range === 'today') return bucket.label.slice(11, 16)
  return range === 'all' && bucket.label.length >= 10 ? bucket.label.slice(0, 7).replace('-', '/') : bucket.label.slice(5).replace('-', '/')
}

function UsageTrend({ buckets, range }: { buckets: TelemetryUsageBucket[]; range: RangeKey }) {
  const { t } = useTranslation()
  const { theme } = useTheme()
  const colors = USAGE_PALETTES[theme]
  const [activeIndex, setActiveIndex] = useState<number | null>(null)
  const points = buckets
  const primaryMax = Math.max(1, ...points.flatMap(point => [point.input_tokens, point.cached_tokens]))
  const outputMax = Math.max(1, ...points.map(point => point.output_tokens))
  const primaryTicks = [primaryMax, Math.round(primaryMax * 0.75), Math.round(primaryMax * 0.5), Math.round(primaryMax * 0.25), 0]
  const outputTicks = [outputMax, Math.round(outputMax * 0.75), Math.round(outputMax * 0.5), Math.round(outputMax * 0.25), 0]
  const pointX = (index: number) => points.length <= 1 ? 50 : (index / (points.length - 1)) * 100
  const pointY = (value: number, scale: number = primaryMax) => 92 - (value / scale) * 82
  const coordinates = (field: 'input_tokens' | 'output_tokens' | 'cached_tokens') => points.map((point, index) => {
    return `${pointX(index)},${pointY(point[field], field === 'output_tokens' ? outputMax : primaryMax)}`
  }).join(' ')
  const fill = points.length ? `0,94 ${coordinates('input_tokens')} 100,94` : ''
  const labelIndexes = [...new Set([0, Math.round((points.length - 1) * .25), Math.round((points.length - 1) * .5), Math.round((points.length - 1) * .75), Math.max(0, points.length - 1)])]
  const activePoint = activeIndex === null ? null : points[activeIndex]

  function selectNearestPoint(clientX: number, target: SVGSVGElement) {
    const bounds = target.getBoundingClientRect()
    const ratio = Math.max(0, Math.min(1, (clientX - bounds.left) / Math.max(1, bounds.width)))
    setActiveIndex(Math.round(ratio * Math.max(0, points.length - 1)))
  }

  if (!points.length) return <div className="mt-5 flex h-64 items-center justify-center rounded-xl border border-dashed border-slate-200 bg-slate-50/70 text-sm text-slate-500 dark:border-slate-800 dark:bg-slate-950/40 dark:text-slate-400">{t('memory.usage.chartEmpty')}</div>

  return <div className="mt-5 grid grid-cols-[3.8rem_minmax(0,1fr)_3.8rem] gap-2" aria-label={t('memory.usage.chartAria')}>
    <div className="flex h-56 flex-col justify-between pb-7 pt-1 text-right font-mono text-[11px] tabular-nums text-slate-500 dark:text-slate-400" aria-label={t('memory.usage.yAxisAria')}>
      {primaryTicks.map((tick, index) => <span key={`${tick}-${index}`}>{compactAmount(tick)}</span>)}
    </div>
    <div className="min-w-0">
      <div className="relative h-56 overflow-hidden rounded-xl border border-slate-100 bg-slate-50/70 px-2 pt-2 dark:border-slate-800 dark:bg-slate-950/40">
        <div className="pointer-events-none absolute inset-x-2 top-2 bottom-7 grid grid-rows-4 border-b border-dashed border-slate-200/80 dark:border-slate-800">
          {[0, 1, 2, 3].map(row => <div key={row} className="border-t border-dashed border-slate-200/80 dark:border-slate-800" />)}
        </div>
        <svg viewBox="0 0 100 100" preserveAspectRatio="none" className="relative z-10 h-[calc(100%-1.25rem)] w-full cursor-crosshair overflow-visible outline-none focus:outline-none" role="group" tabIndex={0} aria-label={t('memory.usage.chartDescAria')} onMouseMove={event => selectNearestPoint(event.clientX, event.currentTarget)} onMouseLeave={() => setActiveIndex(null)} onFocus={() => setActiveIndex(current => current ?? 0)} onKeyDown={event => {
          if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
          event.preventDefault()
          setActiveIndex(current => Math.max(0, Math.min(points.length - 1, (current ?? 0) + (event.key === 'ArrowRight' ? 1 : -1))))
        }}>
          <defs><linearGradient id="usage-input-fill" x1="0" x2="0" y1="0" y2="1"><stop offset="0%" stopColor={colors.input} stopOpacity="0.24" /><stop offset="100%" stopColor={colors.input} stopOpacity="0" /></linearGradient></defs>
          <polygon points={fill} fill="url(#usage-input-fill)" />
          <polyline points={coordinates('input_tokens')} fill="none" stroke={colors.input} strokeWidth="1.5" vectorEffect="non-scaling-stroke" />
          <polyline points={coordinates('output_tokens')} fill="none" stroke={colors.output} strokeWidth="1.5" vectorEffect="non-scaling-stroke" />
          <polyline points={coordinates('cached_tokens')} fill="none" stroke={colors.cache} strokeWidth="1.25" vectorEffect="non-scaling-stroke" />
          {activePoint && activeIndex !== null && <>
            <line x1={pointX(activeIndex)} x2={pointX(activeIndex)} y1="4" y2="92" stroke={colors.crosshair} strokeDasharray="2 3" strokeWidth="0.7" vectorEffect="non-scaling-stroke" />
          </>}
          <rect x="0" y="0" width="100" height="100" fill="transparent" />
        </svg>
        {activePoint && activeIndex !== null && <div className="pointer-events-none absolute inset-x-2 top-2 z-20 h-[calc(100%-1.25rem)]" aria-hidden="true">
          <TrendMarker x={pointX(activeIndex)} y={pointY(activePoint.input_tokens)} color={colors.input} />
          <TrendMarker x={pointX(activeIndex)} y={pointY(activePoint.output_tokens, outputMax)} color={colors.output} />
          <TrendMarker x={pointX(activeIndex)} y={pointY(activePoint.cached_tokens)} color={colors.cache} />
        </div>}
        {activePoint && activeIndex !== null && <div className={`pointer-events-none absolute top-3 z-20 w-48 rounded-lg border border-slate-200/90 bg-white/95 px-3 py-2.5 shadow-lg shadow-slate-900/10 backdrop-blur-sm dark:border-slate-700 dark:bg-slate-900/95 ${pointX(activeIndex) > 72 ? '-translate-x-full -ml-2' : 'ml-2'}`} style={{ left: `${pointX(activeIndex)}%` }} role="status" aria-live="polite">
          <p className="mb-2 font-mono text-xs font-semibold tabular-nums text-slate-700 dark:text-slate-200">{range === 'today' ? activePoint.label : activePoint.label.replaceAll('-', '/')}</p>
          <TooltipMetric label={t('memory.usage.tooltipInput')} value={activePoint.input_tokens} color={colors.input} />
          <TooltipMetric label={t('memory.usage.tooltipOutput')} value={activePoint.output_tokens} color={colors.output} />
          <TooltipMetric label={t('memory.usage.tooltipCache')} value={activePoint.cached_tokens} color={colors.cache} />
        </div>}
        <div className="absolute inset-x-3 bottom-1.5 flex justify-between font-mono text-[11px] tabular-nums text-slate-500 dark:text-slate-400" aria-label={t('memory.usage.xAxisAria')}>
          {labelIndexes.map(index => <span key={`${points[index].label}-${index}`}>{bucketLabel(points[index], range)}</span>)}
        </div>
      </div>
    </div>
    <div className="flex h-56 flex-col justify-between pb-7 pt-1 font-mono text-[11px] tabular-nums text-violet-500/85 dark:text-violet-300/85" aria-label={t('memory.usage.yAxis2Aria')}>
      {outputTicks.map((tick, index) => <span key={`${tick}-${index}`}>{compactAmount(tick)}</span>)}
    </div>
  </div>
}

function UsageHeatmap({ cells, loading, range, asOf }: { cells: TelemetryUsageHeatCell[]; loading: boolean; range: RangeKey; asOf: Date }) {
  const { t } = useTranslation()
  const { theme } = useTheme()
  const currentDay = (asOf.getDay() + 6) % 7
  const isFuture = (weekday: number, hour: number) => range === '7d' && (
    (weekday + 6) % 7 > currentDay || (weekday === asOf.getDay() && hour > asOf.getHours())
  )
  const visibleCells = cells.filter(cell => !isFuture(cell.weekday, cell.hour))
  const values = new Map(visibleCells.map(cell => [`${cell.weekday}:${cell.hour}`, cell]))
  const maxTokens = Math.max(0, ...visibleCells.map(cell => cell.input_tokens + cell.output_tokens))
  // 与 Token 活动日历同一套四分位分级，色阶才对得上。
  const thresholds = heatThresholds(visibleCells.map(cell => cell.input_tokens + cell.output_tokens))
  const usagePalette = USAGE_PALETTES[theme]
  const emptyColor = usagePalette.heatmapEmpty
  const legend = [emptyColor, ...usagePalette.heatLevels]
  const dayOrder = [1, 2, 3, 4, 5, 6, 0]
  const dayLabel = (weekday: number) => new Intl.DateTimeFormat(intlLocale(), { weekday: 'short' })
    .format(new Date(2024, 0, 7 + weekday))
  const description = t(range === '7d' ? 'memory.usage.heatmapWeekDesc' : 'memory.usage.heatmapDesc')

  return <section className="mt-7 rounded-2xl border border-slate-200 bg-white p-5 shadow-[0_1px_2px_rgba(15,23,42,0.03)] dark:border-slate-800 dark:bg-slate-900 sm:p-7" aria-labelledby="usage-heatmap-title">
    <div className="flex items-start gap-3">
      <span className="grid h-10 w-10 shrink-0 place-items-center rounded-xl bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-300"><Grid3X3 size={20} /></span>
      <div>
        <h2 id="usage-heatmap-title" className="font-semibold text-slate-900 dark:text-slate-100">{t('memory.usage.heatmapTitle')}</h2>
        <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">{description}</p>
      </div>
    </div>
    {loading ? <div className="mt-5 h-44 animate-pulse rounded-xl bg-slate-100 dark:bg-slate-800" /> : maxTokens === 0 && range !== '7d' ? <div className="mt-4 rounded-lg border border-dashed border-slate-200 px-4 py-8 text-center text-sm text-slate-500 dark:border-slate-800 dark:text-slate-400">{t('memory.usage.heatmapEmpty')}</div> : (
      <>
        <div className="mt-5 overflow-x-auto pb-1">
          <div className="grid min-w-[690px] grid-cols-[3.5rem_repeat(24,minmax(1.25rem,1fr))] gap-1" role="img" aria-label={description}>
            <span />
            {Array.from({ length: 24 }, (_, hour) => <span key={hour} className="text-center font-mono text-[11px] tabular-nums text-slate-500">{hour % 3 === 0 ? hour.toString().padStart(2, '0') : ''}</span>)}
            {dayOrder.flatMap(weekday => {
              const label = dayLabel(weekday)
              return [
                <span key={`label-${weekday}`} className="flex items-center text-xs text-slate-500 dark:text-slate-400">{label}</span>,
                ...Array.from({ length: 24 }, (_, hour) => {
                  // Keep the full grid, but future slots have no usage fill or tooltip.
                  if (isFuture(weekday, hour)) return <span key={`${weekday}-${hour}`} aria-hidden="true" className="aspect-square min-h-5 rounded-[4px] border border-slate-900/10 dark:border-white/10" style={{ backgroundColor: emptyColor }} />
                  const cell = values.get(`${weekday}:${hour}`)
                  const tokens = (cell?.input_tokens ?? 0) + (cell?.output_tokens ?? 0)
                  const level = heatLevel(tokens, thresholds)
                  const title = t('memory.usage.heatmapCell', { day: label, hour, tokens: amount(tokens), records: cell?.record_count ?? 0 })
                  return <span key={`${weekday}-${hour}`} title={title} aria-label={title} className="aspect-square min-h-5 rounded-[4px] border border-slate-900/10 transition-[background-color] duration-150 hover:ring-1 hover:ring-slate-500/70 dark:border-white/10 dark:hover:ring-slate-300/70" style={{ backgroundColor: level === 0 ? emptyColor : usagePalette.heatLevels[level - 1] }} />
                }),
              ]
            })}
          </div>
        </div>
        <div className="mt-4 flex items-center justify-end gap-1.5 border-t border-slate-100 pt-3 text-xs text-slate-500 dark:border-slate-800 dark:text-slate-400">
          <span>{t('memory.usage.calendarLess')}</span>
          {legend.map(color => <span key={color} className="h-[11px] w-[11px] rounded-[3px]" style={{ backgroundColor: color }} />)}
          <span>{t('memory.usage.calendarMore')}</span>
        </div>
      </>
    )}
  </section>
}

type CalendarMode = 'daily' | 'weekly' | 'cumulative'

const CALENDAR_MODE_LABEL_KEYS: Record<CalendarMode, string> = {
  daily: 'memory.usage.calendarModeDaily',
  weekly: 'memory.usage.calendarModeWeekly',
  cumulative: 'memory.usage.calendarModeCumulative',
}

function calendarDateKey(date: Date) {
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`
}

interface CalendarView {
  buckets: TelemetryUsageBucket[]
  start: Date
  end: Date
}

interface CalendarDay {
  key: string
  date: Date
  input: number
  output: number
  tokens: number
  records: number
}

interface CalendarWeek {
  days: (CalendarDay | null)[]
  start: Date
  end: Date
  tokens: number
  monthLabel: string
  yearLabel: string
}

// GitHub 风格的滚动一年日历图：列 = 自然周（周一起），行 = 星期几，
// 颜色分级用非零值的四分位数，避免个别极端日把其余日子压成最浅色。
function UsageCalendar({ view }: { view: CalendarView | null }) {
  const { t } = useTranslation()
  const { theme } = useTheme()
  const [mode, setMode] = useState<CalendarMode>('daily')
  const locale = intlLocale()
  const repeatedMonth = view && view.start.getMonth() === view.end.getMonth() ? view.start.getMonth() : null
  const usagePalette = USAGE_PALETTES[theme]
  const palette = [usagePalette.calendarEmpty, ...usagePalette.heatLevels]

  const { weeks, totalTokens, activeDays, cumulativeByDay } = useMemo(() => {
    const weeks: CalendarWeek[] = []
    const cumulativeByDay = new Map<string, number>()
    let totalTokens = 0
    let activeDays = 0
    if (!view) return { weeks, totalTokens, activeDays, cumulativeByDay }

    const { buckets, start, end } = view
    const byDay = new Map(buckets.map(bucket => [bucket.label, bucket]))
    const startMonday = new Date(start.getFullYear(), start.getMonth(), start.getDate() - ((start.getDay() + 6) % 7))
    const monthFormat = new Intl.DateTimeFormat(locale, { month: 'short' })
    const yearFormat = new Intl.DateTimeFormat(locale, { year: 'numeric' })
    let lastLabeledMonth = -1
    let lastLabelColumn = -3
    for (let cursor = startMonday; cursor <= end; cursor = new Date(cursor.getFullYear(), cursor.getMonth(), cursor.getDate() + 7)) {
      const days: CalendarWeek['days'] = []
      const weekEnd = new Date(cursor.getFullYear(), cursor.getMonth(), cursor.getDate() + 6)
      const firstDay = cursor < start ? start : cursor
      const lastDay = weekEnd > end ? end : weekEnd
      let weekTokens = 0
      for (let offset = 0; offset < 7; offset++) {
        const date = new Date(cursor.getFullYear(), cursor.getMonth(), cursor.getDate() + offset)
        if (date < start || date > end) {
          days.push(null)
          continue
        }
        const key = calendarDateKey(date)
        const bucket = byDay.get(key)
        const tokens = bucket ? bucket.input_tokens + bucket.output_tokens : 0
        totalTokens += tokens
        if (tokens > 0) activeDays++
        weekTokens += tokens
        cumulativeByDay.set(key, totalTokens)
        days.push({ key, date, input: bucket?.input_tokens ?? 0, output: bucket?.output_tokens ?? 0, tokens, records: bucket?.record_count ?? 0 })
      }
      // 首尾周以实际范围端点标月；中间周以周四为准，标签至少隔 3 列。
      const labelDate = weeks.length === 0 ? firstDay : weekEnd >= end ? lastDay : new Date(cursor.getFullYear(), cursor.getMonth(), cursor.getDate() + 3)
      const month = labelDate.getMonth()
      let monthLabel = ''
      let yearLabel = ''
      if (month !== lastLabeledMonth && weeks.length - lastLabelColumn >= 3) {
        monthLabel = monthFormat.format(labelDate)
        if (month === repeatedMonth) yearLabel = yearFormat.format(labelDate)
        lastLabeledMonth = month
        lastLabelColumn = weeks.length
      }
      weeks.push({ days, start: firstDay, end: lastDay, tokens: weekTokens, monthLabel, yearLabel })
    }
    return { weeks, totalTokens, activeDays, cumulativeByDay }
  }, [view, locale, repeatedMonth])

  const thresholds = useMemo(() => heatThresholds(
    mode === 'weekly'
      ? weeks.map(week => week.tokens)
      : mode === 'cumulative'
        ? [...cumulativeByDay.values()]
        : weeks.flatMap(week => week.days.map(day => day?.tokens ?? 0)),
  ), [mode, weeks, cumulativeByDay])

  const fullDate = useMemo(() => new Intl.DateTimeFormat(locale, { year: 'numeric', month: 'short', day: 'numeric' }), [locale])
  const shortDate = useMemo(() => new Intl.DateTimeFormat(locale, { month: 'short', day: 'numeric' }), [locale])
  const weekdayLabels = useMemo(() => {
    const format = new Intl.DateTimeFormat(locale, { weekday: 'short' })
    return [0, 2, 4].map(offset => format.format(new Date(2024, 0, 1 + offset)))
  }, [locale])

  function cellValue(day: CalendarDay, week: CalendarWeek) {
    if (mode === 'weekly') return week.tokens
    if (mode === 'cumulative') return cumulativeByDay.get(day.key) ?? 0
    return day.tokens
  }

  function cellTitle(day: CalendarDay, week: CalendarWeek) {
    if (mode === 'weekly') {
      const endFormat = week.start.getFullYear() === week.end.getFullYear() ? shortDate : fullDate
      return t('memory.usage.calendarWeekCell', { start: fullDate.format(week.start), end: endFormat.format(week.end), tokens: amount(week.tokens) })
    }
    if (mode === 'cumulative') {
      return t('memory.usage.calendarCumCell', { date: fullDate.format(day.date), tokens: amount(cumulativeByDay.get(day.key) ?? 0) })
    }
    return t('memory.usage.calendarCell', { date: fullDate.format(day.date), tokens: amount(day.tokens), input: amount(day.input), output: amount(day.output), records: day.records })
  }

  return <section className="mt-7 rounded-2xl border border-slate-200 bg-white p-5 shadow-[0_1px_2px_rgba(15,23,42,0.03)] dark:border-slate-800 dark:bg-slate-900 sm:p-7" aria-labelledby="usage-calendar-title">
    <div className="flex flex-wrap items-start justify-between gap-3">
      <div className="flex items-start gap-3">
        <span className="grid h-10 w-10 shrink-0 place-items-center rounded-xl bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-300"><Activity size={20} /></span>
        <div>
          <h2 id="usage-calendar-title" className="font-semibold text-slate-900 dark:text-slate-100">{t('memory.usage.calendarTitle')}</h2>
          <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">{t('memory.usage.calendarDesc', { mode: t(CALENDAR_MODE_LABEL_KEYS[mode]) })}</p>
        </div>
      </div>
      <div className="flex rounded-lg bg-slate-100 p-1 dark:bg-slate-800" role="tablist" aria-label={t('memory.usage.calendarModeLabel')}>
        {(Object.keys(CALENDAR_MODE_LABEL_KEYS) as CalendarMode[]).map(key => (
          <button key={key} type="button" role="tab" aria-selected={mode === key} onClick={() => setMode(key)} className={`rounded-md px-3 py-1.5 text-xs font-medium transition focus:outline-none focus-visible:ring-2 focus-visible:ring-emerald-500 ${mode === key ? 'bg-white text-emerald-700 shadow-sm dark:bg-slate-700 dark:text-emerald-300' : 'text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-100'}`}>{t(CALENDAR_MODE_LABEL_KEYS[key])}</button>
        ))}
      </div>
    </div>
    {!view ? <div className="mt-5 h-40 animate-pulse rounded-xl bg-slate-100 dark:bg-slate-800" /> : totalTokens === 0 ? (
      <div className="mt-4 rounded-lg border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500 dark:border-slate-800 dark:text-slate-400">{t('memory.usage.calendarEmpty')}</div>
    ) : (
      <>
        <div className="mt-5 overflow-x-auto pb-1">
          <div className="flex min-w-full gap-[3px]" role="img" aria-label={t('memory.usage.calendarAria')}>
            <div className="flex w-8 shrink-0 flex-col gap-[3px]">
              {repeatedMonth !== null && <span className="h-4" />}
              <span className="h-4" />
              {[0, 1, 2, 3, 4, 5, 6].map(row => (
                <span key={row} className="h-[11px] text-[11px] leading-[11px] text-slate-500 dark:text-slate-400">{row % 2 === 0 ? weekdayLabels[row / 2] : ''}</span>
              ))}
            </div>
            {weeks.map((week, index) => {
              const labelClass = `flex h-4 whitespace-nowrap text-[11px] font-medium leading-4 text-slate-500 dark:text-slate-400 ${index >= weeks.length - 2 ? 'justify-end' : ''}`
              return <div key={index} className="flex min-w-[11px] flex-1 flex-col gap-[3px]">
                {repeatedMonth !== null && <span className={labelClass}>{week.yearLabel}</span>}
                <span className={labelClass}>{week.monthLabel}</span>
                {week.days.map((day, row) => {
                  if (!day) return <span key={row} className="h-[11px]" />
                  const title = cellTitle(day, week)
                  return <span key={day.key} title={title} aria-label={title} className="h-[11px] w-full rounded-[3px] transition-[background-color] duration-150 hover:ring-1 hover:ring-slate-500/70 dark:hover:ring-slate-300/70" style={{ backgroundColor: palette[heatLevel(cellValue(day, week), thresholds)] }} />
                })}
              </div>
            })}
          </div>
        </div>
        <div className="mt-4 flex flex-wrap items-center justify-between gap-3 border-t border-slate-100 pt-4 dark:border-slate-800">
          <div className="flex items-center gap-1.5 text-xs text-slate-500 dark:text-slate-400">
            <span>{t('memory.usage.calendarLess')}</span>
            {palette.map(color => <span key={color} className="h-[11px] w-[11px] rounded-[3px]" style={{ backgroundColor: color }} />)}
            <span>{t('memory.usage.calendarMore')}</span>
          </div>
          <p className="font-mono text-xs tabular-nums text-slate-500 dark:text-slate-400">{t('memory.usage.calendarSummary', { tokens: compactAmount(totalTokens), days: activeDays })}</p>
        </div>
      </>
    )}
  </section>
}

function PricingRateInput({ label, rate, disabled, onCommit }: {
  label: string
  rate: number
  disabled: boolean
  onCommit: (value: number) => Promise<void>
}) {
  const [draft, setDraft] = useState<string | null>(null)
  return <label className="text-xs text-slate-500 dark:text-slate-400">
    <span className="mb-1 block">{label}</span>
    <input type="number" min="0" step="any" inputMode="decimal" disabled={disabled}
      value={draft ?? (rate || '')} onChange={event => setDraft(event.target.value)}
      onKeyDown={event => { if (event.key === 'Enter') event.currentTarget.blur() }}
      onBlur={event => {
        if (draft === null || event.currentTarget.validity.badInput) return
        const next = draft === '' ? 0 : Number(draft)
        if (!Number.isFinite(next) || next < 0) return
        if (next === rate) { setDraft(null); return }
        void onCommit(next).then(
          () => setDraft(current => current === draft ? null : current),
          () => { /* Retain the draft so another blur can retry. */ },
        )
      }}
      className="h-9 w-full rounded-lg border border-slate-200 bg-white px-2.5 font-mono text-sm tabular-nums text-slate-800 outline-none focus:border-emerald-500 focus:ring-2 focus:ring-emerald-500/15 disabled:opacity-60 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100" />
  </label>
}

function PricingEstimator({
  groups,
  rules,
  onRateChange,
  ready,
  error,
  onRetry,
  expanded,
  onToggle,
}: {
  groups: TelemetryUsageCostGroup[]
  rules: Record<string, PricingRule>
  onRateChange: (key: string, field: keyof PricingRule, rate: number) => Promise<void>
  ready: boolean
  error: string
  onRetry?: () => void
  expanded: boolean
  onToggle: () => void
}) {
  const { t } = useTranslation()
  const stats = useMemo(() => {
    let cost = 0
    let pricedTokens = 0
    let totalTokens = 0
    for (const group of groups) {
      const tokens = group.input_tokens + group.output_tokens
      totalTokens += tokens
      const estimate = groupCost(group, rules[pricingKey(group)])
      if (estimate !== null) {
        cost += estimate
        pricedTokens += tokens
      }
    }
    return { cost, pricedTokens, totalTokens }
  }, [groups, rules])
  const coverage = stats.totalTokens > 0 ? Math.round((stats.pricedTokens / stats.totalTokens) * 100) : 0
  const configured = stats.pricedTokens > 0
  const containsEstimated = groups.some(group => group.estimated_tokens > 0 && groupCost(group, rules[pricingKey(group)]) !== null)

  return <section className="mt-7 rounded-2xl border border-slate-200 bg-white p-5 dark:border-slate-800 dark:bg-slate-900 sm:p-7" aria-labelledby="usage-cost-title">
    <div className="flex flex-wrap items-start justify-between gap-4">
      <div className="flex min-w-0 items-start gap-3">
        <span className="grid h-10 w-10 shrink-0 place-items-center rounded-xl bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-300"><Calculator size={20} /></span>
        <div>
          <h2 id="usage-cost-title" className="font-semibold text-slate-900 dark:text-slate-100">{t('memory.usage.costTitle')}</h2>
          <p className="mt-1 max-w-2xl text-sm text-slate-500 dark:text-slate-400">{t('memory.usage.costDesc')}</p>
        </div>
      </div>
      <button type="button" onClick={onToggle} className="inline-flex h-9 items-center gap-2 rounded-lg border border-slate-200 px-3 text-xs font-medium text-slate-600 transition hover:border-slate-300 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-500 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800">
        <SlidersHorizontal size={14} />{t(expanded ? 'memory.usage.costHide' : 'memory.usage.costConfigure')}
      </button>
    </div>
    <div className="mt-5 flex flex-wrap items-end justify-between gap-4 border-t border-slate-100 pt-5 dark:border-slate-800">
      <div>
        <p className="text-xs font-medium text-slate-500 dark:text-slate-400">{t('memory.usage.costEstimated')}</p>
        <p className="mt-1 font-mono text-3xl font-semibold tracking-[-0.03em] tabular-nums text-slate-900 dark:text-slate-100">{configured ? new Intl.NumberFormat(intlLocale(), { style: 'currency', currency: 'USD', minimumFractionDigits: stats.cost < 1 ? 4 : 2, maximumFractionDigits: stats.cost < 1 ? 4 : 2 }).format(stats.cost) : '—'}</p>
      </div>
      <div className="max-w-lg text-right text-xs text-slate-500 dark:text-slate-400">
        <p>{configured ? t('memory.usage.costCoverage', { pct: coverage }) : t('memory.usage.costCoverageNone')}</p>
        {containsEstimated && <p className="mt-1 text-amber-600 dark:text-amber-300">{t('memory.usage.costEstimatedWarning')}</p>}
      </div>
    </div>
    {error && <div className="mt-4 flex flex-wrap items-center gap-2 text-xs text-amber-700 dark:text-amber-300" role="alert">
      <span className="break-words">{error}</span>
      {onRetry && <button type="button" className="underline" onClick={onRetry}>{t('memory.usage.costRetry')}</button>}
    </div>}
    {expanded && <div className="mt-5 border-t border-slate-100 pt-5 dark:border-slate-800">
      <h3 className="text-sm font-semibold text-slate-800 dark:text-slate-100">{t('memory.usage.costRulesTitle')}</h3>
      <p className="mt-1 text-xs leading-5 text-slate-500 dark:text-slate-400">{t('memory.usage.costRulesHint')}</p>
      <div className="mt-4 space-y-2">
        {groups.map(group => {
          const key = pricingKey(group)
          const rule = rules[key] ?? { input: 0, output: 0, cache: 0 }
          const estimate = groupCost(group, rule)
          return <div key={key} className="grid gap-3 rounded-xl bg-slate-50 px-3 py-3 dark:bg-slate-950/50 lg:grid-cols-[minmax(10rem,1fr)_repeat(3,minmax(6rem,0.65fr))_7rem] lg:items-end">
            <div className="min-w-0"><p className="truncate text-sm font-medium text-slate-800 dark:text-slate-100">{group.model || t('memory.usage.costUnknownModel')}</p><p className="mt-0.5 text-xs text-slate-500">{sourceLabel(group.source)} · {compactAmount(group.input_tokens + group.output_tokens)}</p></div>
            {(['input', 'output', 'cache'] as const).map(field => <PricingRateInput key={field}
              label={t(`memory.usage.cost${field === 'input' ? 'Input' : field === 'output' ? 'Output' : 'Cache'}Rate`)}
              rate={rule[field]} disabled={!ready} onCommit={value => onRateChange(key, field, value)} />)}
            <div className="text-right"><p className="text-[11px] text-slate-500">{t('memory.usage.costEstimated')}</p><p className="mt-1 font-mono text-sm font-semibold tabular-nums">{estimate === null ? '—' : new Intl.NumberFormat(intlLocale(), { style: 'currency', currency: 'USD', minimumFractionDigits: estimate < 1 ? 4 : 2, maximumFractionDigits: estimate < 1 ? 4 : 2 }).format(estimate)}</p></div>
          </div>
        })}
      </div>
    </div>}
  </section>
}

export const UsageAnalytics = memo(function UsageAnalytics({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
  const { theme } = useTheme()
  const usagePalette = USAGE_PALETTES[theme]
  const { loadUsageAnalytics, loadUsageCalendar, checkTelemetry } = useTelemetryFields('loadUsageAnalytics', 'loadUsageCalendar', 'checkTelemetry')
  const [tab, setTab] = useState<TabKey>('trend')
  const [range, setRange] = useState<RangeKey>('today')
  const [source, setSource] = useState('all')
  const [model, setModel] = useState('')
  const [view, setView] = useState<{ result: TelemetryUsageAnalytics; range: RangeKey; source: string; model: string; asOf: Date } | null>(null)
  const analytics = view?.range === range && view.source === source && view.model === model ? view.result : null
  const knownModels = view?.source === source ? view.result.models ?? [] : []
  const modelOptions = model && !knownModels.includes(model) ? [...knownModels, model] : knownModels
  const [loading, setLoading] = useState(true)
  const [refreshing, setRefreshing] = useState(false)
  const [loadError, setLoadError] = useState('')
  const [pricingRules, setPricingRules] = useState<Record<string, PricingRule>>({})
  const [pricingReady, setPricingReady] = useState(false)
  const [pricingLoadError, setPricingLoadError] = useState('')
  const [pricingSaveError, setPricingSaveError] = useState('')
  const priceQueue = useRef<Promise<void>>(Promise.resolve())
  const [pricingExpanded, setPricingExpanded] = useState(false)
  const [calendarView, setCalendarView] = useState<CalendarView | null>(null)
  const requestVersion = useRef(0)
  const calendarVersion = useRef(0)

  const reloadPricing = useCallback(() => {
    priceQueue.current = priceQueue.current.then(async () => {
      try {
        setPricingRules(await loadUsagePricing())
        setPricingReady(true)
        setPricingLoadError('')
      } catch (error) {
        setPricingLoadError(`${t('memory.usage.costLoadError')} ${String(error)}`)
      }
    })
  }, [t])

  function commitRate(key: string, field: keyof PricingRule, rate: number) {
    const request = priceQueue.current.then(async () => {
      const next = await saveUsageRate(key, field, rate)
      setPricingRules(rules => ({ ...rules, [key]: next }))
      setPricingSaveError('')
    })
    priceQueue.current = request.catch(error => {
      setPricingSaveError(`${t('memory.usage.costSaveError')} ${String(error)}`)
    })
    return request
  }

  useEffect(() => { if (active) reloadPricing() }, [active, reloadPricing])

  // One fetch path for polling, backend events and manual refresh. Old filter
  // responses cannot overwrite the current view, including after hiding it.
  const reloadAnalytics = useCallback(async () => {
    const version = ++requestVersion.current
    const asOf = new Date()
    try {
      const result = await loadUsageAnalytics({ ...boundsFor(range, asOf), source, model })
      if (version === requestVersion.current) {
        setView({ result, range, source, model, asOf })
        setLoadError('')
      }
    } catch (error) {
      if (version === requestVersion.current) setLoadError(String(error))
    } finally {
      if (version === requestVersion.current) setLoading(false)
    }
  }, [range, source, model, loadUsageAnalytics])

  // The activity calendar covers a rolling year regardless of the range
  // selector, so it fetches its own day buckets keyed only by source and model.
  const reloadCalendar = useCallback(async () => {
    const version = ++calendarVersion.current
    const now = new Date()
    const start = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 364)
    const end = new Date(now.getFullYear(), now.getMonth(), now.getDate())
    const tomorrow = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1)
    try {
      const buckets = await loadUsageCalendar({ startAt: start.toISOString(), endAt: tomorrow.toISOString(), source, model })
      if (version === calendarVersion.current) setCalendarView({ buckets, start, end })
    } catch {
      if (version === calendarVersion.current) setCalendarView({ buckets: [], start, end })
    }
  }, [source, model, loadUsageCalendar])

  useEffect(() => {
    if (active) setLoading(true)
    // The analytics response already contains the overview and details. Avoid
    // queuing another summary/detail batch behind the same database lock.
    return () => { requestVersion.current += 1 }
  }, [range, source, model, active])

  useEffect(() => {
    if (!active) return
    setCalendarView(null)
    void reloadCalendar()
    return () => { calendarVersion.current += 1 }
  }, [active, reloadCalendar])

  useVisiblePolling(reloadAnalytics, 30_000, active)
  useEffect(() => {
    if (!active) return
    let alive = true
    let unlisten: (() => void) | undefined
    void listen('telemetry-updated', () => { if (alive) { void reloadAnalytics(); void reloadCalendar(); reloadPricing() } })
      .then(stop => { if (alive) unlisten = stop; else stop() })
      .catch(() => { /* Polling remains the fallback outside Tauri. */ })
    return () => { alive = false; unlisten?.() }
  }, [reloadAnalytics, reloadCalendar, reloadPricing, active])

  const totals = { input: analytics?.input_tokens ?? 0, output: analytics?.output_tokens ?? 0, cache: analytics?.cached_tokens ?? 0 }
  const currentTotal = totals.input + totals.output
  const estimatedTokens = analytics?.estimated_tokens ?? 0
  const estimatedShare = currentTotal > 0 ? (estimatedTokens / currentTotal) * 100 : 0
  const cacheRatio = totals.input > 0 ? (totals.cache / totals.input) * 100 : 0

  async function refresh() {
    if (refreshing) return
    setRefreshing(true)
    try {
      await checkTelemetry({ limit: 20, refreshUsage: true })
      setLoading(true)
      void reloadCalendar()
      await reloadAnalytics()
    } catch (error) {
      setLoadError(String(error))
    } finally { setRefreshing(false); setLoading(false) }
  }

  return <div className="fluent-usage h-full overflow-y-auto bg-[var(--app-canvas)] text-slate-900 dark:text-slate-100">
    <div className="app-page-fluid py-6 lg:py-8">
      <header className="fluent-page-header flex flex-wrap items-start justify-between gap-4">
        <div>
          <h1 className="font-bold tracking-[-0.025em]">{t('nav.usage')}</h1>
          <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">{t('memory.usage.desc')}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <select id="usage-source" aria-label={t('memory.usage.sourceLabel')} value={source} onChange={event => { setSource(event.target.value); setModel('') }} className="h-10 py-0 text-sm"><option value="all">{t('memory.usage.allSources')}</option>{(view?.result.sources ?? []).map(item => <option key={item} value={item}>{sourceLabel(item)}</option>)}</select>
          <select aria-label={t('memory.usage.modelFilterLabel')} value={model} onChange={event => setModel(event.target.value)} disabled={view?.source !== source} className="h-10 min-w-0 max-w-full py-0 text-sm sm:max-w-[16rem]">
            <option value="">{t('memory.usage.allModels')}</option>
            {modelOptions.map(name => <option key={name} value={name}>{name}</option>)}
          </select>
          <div className="relative"><select aria-label={t('memory.usage.rangeLabel')} value={range} onChange={event => setRange(event.target.value as RangeKey)} className="app-select-with-icon h-10 py-0 text-sm"><option value="today">{t('memory.usage.rangeToday')}</option><option value="7d">{t('memory.usage.range7d')}</option><option value="30d">{t('memory.usage.range30d')}</option><option value="all">{t('memory.usage.rangeAll')}</option></select><CalendarDays size={16} className="pointer-events-none absolute left-3 top-3 text-[var(--app-secondary)]" aria-hidden="true" /></div>
          <button type="button" onClick={() => { void refresh() }} disabled={refreshing} className="inline-flex h-10 items-center gap-2 rounded-lg border border-slate-200 bg-white px-3 text-sm font-medium text-slate-700 transition hover:border-slate-300 hover:bg-slate-50 disabled:cursor-wait disabled:opacity-60 focus:outline-none focus-visible:ring-2 focus-visible:ring-blue-500 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"><RefreshCw size={16} className={refreshing ? 'animate-spin motion-reduce:animate-none' : ''} />{t('memory.usage.rescan')}</button>
        </div>
      </header>
      {loadError && <div role="alert" className="mt-4 rounded-lg bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
        <p className="break-words">{loadError}</p>
        <ErrorRecovery onRetry={() => { void refresh() }} disabled={refreshing} />
      </div>}


      <section className="mt-7 rounded-2xl border border-slate-200 bg-white p-5 shadow-[0_1px_2px_rgba(15,23,42,0.03)] dark:border-slate-800 dark:bg-slate-900 sm:p-7" aria-label={t('memory.usage.overviewLabel')}>
        <div className="flex flex-wrap items-start justify-between gap-5"><div className="flex items-center gap-4"><span className="grid h-12 w-12 place-items-center rounded-2xl bg-blue-50 text-blue-500 dark:bg-blue-500/15 dark:text-blue-300"><Zap size={25} /></span><div><p className="text-sm font-medium text-slate-500 dark:text-slate-400">{t('memory.usage.totalLabel')}</p><p className="mt-0.5 font-mono text-3xl font-semibold tracking-[-0.04em] tabular-nums sm:text-4xl">{loading ? '—' : amount(currentTotal)}</p><p className="mt-1 text-xs text-slate-500">{loading ? t('memory.usage.totalLoading') : `${t('memory.usage.totalSubtext', { value: compactAmount(currentTotal) })}${estimatedTokens > 0 ? ` · ${t('memory.usage.totalSubtextEstimated', { pct: estimatedShare >= 1 ? estimatedShare.toFixed(0) : '<1' })}` : ''}`}</p></div></div><div className="grid min-w-[14rem] grid-cols-2 divide-x divide-slate-100 rounded-xl border border-slate-100 dark:divide-slate-800 dark:border-slate-800"><div className="px-4 py-3"><p className="text-xs font-medium text-slate-500">{t('memory.usage.ledgerLabel')}</p><p className="mt-1 font-mono text-xl font-semibold tabular-nums">{loading ? '—' : amount(analytics?.record_count ?? 0)}</p></div><div className="px-4 py-3"><p className="text-xs font-medium text-slate-500">{t('memory.usage.detailLabel')}</p><p className="mt-1 text-sm font-semibold text-slate-600 dark:text-slate-300">{loading ? '—' : analytics?.truncated_records ? t('memory.usage.detailLatest') : t('memory.usage.detailAll')}</p></div></div></div>
        <div className="mt-6 grid gap-3 sm:grid-cols-2 xl:grid-cols-4"><Metric icon={<BarChart3 size={16} />} label={t('memory.usage.inputLabel')} value={amount(totals.input)} color={usagePalette.input} /><Metric icon={<Sparkles size={16} />} label={t('memory.usage.outputLabel')} value={amount(totals.output)} color={usagePalette.output} /><Metric icon={<Database size={16} />} label={t('memory.usage.cacheLabel')} value={amount(totals.cache)} color={usagePalette.cache} /><div className="rounded-xl border border-slate-100 px-4 py-3 dark:border-slate-800"><div className="flex items-center justify-between text-sm text-slate-500"><span>{t('memory.usage.cacheHitLabel')}</span>{analytics && analytics.cache_capable === false ? <span className="font-semibold text-slate-500 dark:text-slate-400">—</span> : <span className="font-semibold text-emerald-600 dark:text-emerald-400">{Math.min(100, cacheRatio).toFixed(1)}%</span>}</div>{analytics && analytics.cache_capable === false ? <p className="mt-3 text-xs leading-5 text-slate-500 dark:text-slate-400">{t('memory.usage.cacheUnavailable')}</p> : <div className="mt-3 h-1.5 overflow-hidden rounded-full bg-slate-100 dark:bg-slate-800"><div className="h-full rounded-full bg-emerald-500 transition-[width] duration-200 motion-reduce:transition-none" style={{ width: `${Math.min(100, cacheRatio)}%` }} /></div>}</div></div>
        <div className="mt-3 grid gap-3 md:grid-cols-2">
          <OutputSpeed label={t('memory.usage.endToEndSpeedLabel')} loading={loading}
            rate={analytics?.end_to_end_tokens_per_second}
            detail={analytics?.end_to_end_speed_samples
              ? t('memory.usage.endToEndSpeedSamples', { count: analytics.end_to_end_speed_samples })
              : t('memory.usage.endToEndSpeedUnavailable')} />
          <OutputSpeed label={t('memory.usage.speedLabel')} loading={loading}
            rate={analytics?.output_tokens_per_second}
            detail={analytics?.speed_samples
              ? t('memory.usage.speedSamples', { count: analytics.speed_samples })
              : t('memory.usage.speedUnavailable')} />
        </div>
      </section>

      <UsageCalendar view={calendarView} />

      <section className="mt-7 rounded-2xl border border-slate-200 bg-white p-5 shadow-[0_1px_2px_rgba(15,23,42,0.03)] dark:border-slate-800 dark:bg-slate-900 sm:p-7"><div className="flex flex-wrap items-center justify-between gap-3"><div className="flex rounded-lg bg-slate-100 p-1 dark:bg-slate-800" role="tablist" aria-label={t('memory.usage.tablistLabel')}><Tab active={tab === 'trend'} icon={<Gauge size={15} />} onClick={() => setTab('trend')}>{t('memory.usage.tabTrend')}</Tab><Tab active={tab === 'records'} icon={<FileClock size={15} />} onClick={() => setTab('records')}>{t('memory.usage.tabRecords')}</Tab></div><p className="text-sm text-slate-500 dark:text-slate-400">{t(RANGE_LABEL_KEYS[range])} · {source === 'all' ? t('memory.usage.allSources') : sourceLabel(source)}{model && ` · ${model}`}</p></div>
        {tab === 'trend' ? <><div className="mt-6 flex items-center justify-between"><h2 className="text-lg font-semibold tracking-[-0.015em]">{t('memory.usage.trendTitle')}</h2><div className="hidden items-center gap-3 text-xs text-slate-500 sm:flex"><Legend color={usagePalette.input} label={t('memory.usage.legendInput')} /><Legend color={usagePalette.output} label={t('memory.usage.legendOutput')} /><Legend color={usagePalette.cache} label={t('memory.usage.legendCache')} /></div></div>{loading ? <div className="mt-5 h-64 animate-pulse rounded-xl bg-slate-100 dark:bg-slate-800" /> : <UsageTrend buckets={analytics?.buckets ?? []} range={range} />}</> : loading ? <div className="mt-5 h-64 animate-pulse rounded-xl bg-slate-100 dark:bg-slate-800" /> : <UsageRecords events={analytics?.records ?? []} truncated={Boolean(analytics?.truncated_records)} />}
      </section>

      {(analytics?.daily_only_tokens ?? 0) > 0 && <p role="status" className="mt-5 text-sm text-amber-700 dark:text-amber-300">{t('memory.usage.dailyOnlyHint', { tokens: amount(analytics?.daily_only_tokens ?? 0) })}</p>}
      <UsageHeatmap cells={analytics?.heatmap ?? []} loading={loading} range={range} asOf={view?.asOf ?? new Date()} />

      <PricingEstimator
        groups={analytics?.cost_groups ?? []}
        rules={pricingRules}
        onRateChange={commitRate}
        ready={pricingReady}
        error={pricingLoadError || pricingSaveError}
        onRetry={pricingLoadError ? reloadPricing : undefined}
        expanded={pricingExpanded}
        onToggle={() => setPricingExpanded(value => !value)}
      />
    </div>
  </div>
})

function Metric({ icon, label, value, color }: { icon: React.ReactNode; label: string; value: string; color: string }) { return <div className="rounded-xl border border-slate-100 px-4 py-3 dark:border-slate-800"><div className="flex items-center gap-2 text-sm text-slate-500"><span style={{ color }}>{icon}</span>{label}</div><p className="mt-2 font-mono text-xl font-semibold tracking-[-0.02em] tabular-nums">{value}</p></div> }
function Tab({ active, icon, children, onClick }: { active: boolean; icon: React.ReactNode; children: React.ReactNode; onClick: () => void }) { return <button type="button" role="tab" aria-selected={active} onClick={onClick} className={`inline-flex items-center gap-2 rounded-md px-3 py-2 text-sm font-medium transition focus:outline-none focus-visible:ring-2 focus-visible:ring-emerald-500 ${active ? 'bg-white text-emerald-700 shadow-sm dark:bg-slate-700 dark:text-emerald-300' : 'text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-100'}`}>{icon}{children}</button> }
function Legend({ color, label }: { color: string; label: string }) { return <span className="inline-flex items-center gap-1.5"><i className="h-2 w-2 rounded-full" style={{ backgroundColor: color }} />{label}</span> }
function TooltipMetric({ label, value, color }: { label: string; value: number; color: string }) { return <p className="flex items-center justify-between gap-3 font-mono text-xs leading-6 tabular-nums text-slate-600 dark:text-slate-300"><span className="inline-flex items-center gap-1.5"><i className="h-2 w-2 rounded-full" style={{ backgroundColor: color }} />{label}</span><span>{amount(value)}</span></p> }
function TrendMarker({ x, y, color }: { x: number; y: number; color: string }) { return <i className="absolute h-2.5 w-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white shadow-sm dark:border-slate-900" style={{ left: `${x}%`, top: `${y}%`, backgroundColor: color }} /> }

function OutputSpeed({ label, rate, detail, loading }: { label: string; rate?: number | null; detail: string; loading: boolean }) {
  const { t } = useTranslation()
  const format = new Intl.NumberFormat(intlLocale(), { maximumFractionDigits: 1 })
  const value = rate == null ? null : rate > 0 && rate < 0.1 ? `<${format.format(0.1)}` : format.format(rate)
  return <div className="rounded-xl border border-slate-100 px-4 py-3 dark:border-slate-800">
    <p className="flex items-center gap-2 text-sm text-slate-500 dark:text-slate-400"><Gauge size={16} aria-hidden="true" />{label}</p>
    <p className="mt-2 font-mono text-xl font-semibold tabular-nums">{loading || value === null ? '—' : t('memory.usage.speedValue', { value })}</p>
    {!loading && <p className="mt-1 text-xs leading-5 text-slate-500 dark:text-slate-400">{detail}</p>}
  </div>
}

function UsageRecords({ events, truncated }: { events: TelemetryUsageRecord[]; truncated: boolean }) {
  const { t } = useTranslation()
  const { theme } = useTheme()
  const colors = USAGE_PALETTES[theme]
  if (!events.length) return <div className="flex min-h-64 flex-col items-center justify-center text-center"><span className="grid h-11 w-11 place-items-center rounded-xl bg-slate-100 text-slate-500 dark:bg-slate-800"><FileClock size={20} /></span><h2 className="mt-3 font-medium">{t('memory.usage.recordsEmptyTitle')}</h2><p className="mt-1 max-w-md text-sm text-slate-500">{t('memory.usage.recordsEmptyDesc')}</p></div>
  return <><div className="mt-4 flex items-center justify-between text-xs text-slate-500 dark:text-slate-400"><span>{t('memory.usage.tableInfoOrder')}</span>{truncated && <span>{t('memory.usage.tableInfoTruncated')}</span>}</div><div className="mt-2 overflow-x-auto rounded-xl border border-slate-100 dark:border-slate-800"><table className="min-w-[850px] w-full text-left text-sm"><thead className="border-b border-slate-100 bg-slate-50/80 text-xs font-medium text-slate-500 dark:border-slate-800 dark:bg-slate-950/40"><tr><th className="px-5 py-3.5">{t('memory.usage.thTime')}</th><th className="px-5 py-3.5">{t('memory.usage.thSource')}</th><th className="px-5 py-3.5">{t('memory.usage.thModel')}</th><th className="px-5 py-3.5 text-right">{t('memory.usage.thInput')}</th><th className="px-5 py-3.5 text-right">{t('memory.usage.thOutput')}</th><th className="px-5 py-3.5 text-right">{t('memory.usage.thCache')}</th><th className="px-5 py-3.5 text-right">{t('memory.usage.thTotal')}</th><th className="px-5 py-3.5">{t('memory.usage.thOrigin')}</th></tr></thead><tbody className="divide-y divide-slate-100 dark:divide-slate-800">{events.map(event => <tr key={event.record_id} className="transition hover:bg-slate-50/70 dark:hover:bg-slate-800/40"><td className="whitespace-nowrap px-5 py-4 font-mono text-xs text-slate-500">{displayTime(event.occurred_at)}</td><td className="px-5 py-4 font-medium">{sourceLabel(event.source)}</td><td className="px-5 py-4 text-slate-600 dark:text-slate-300"><span className="rounded bg-slate-100 px-2 py-1 text-xs dark:bg-slate-800">{event.model ?? (event.record_kind === 'session_total' ? t('memory.usage.modelSessionTotal') : t('memory.usage.modelUnset'))}</span></td><td className="px-5 py-4 text-right font-mono tabular-nums">{amount(event.input_tokens)}</td><td className="px-5 py-4 text-right font-mono tabular-nums">{amount(event.output_tokens)}</td><td className="px-5 py-4 text-right font-mono tabular-nums" style={{ color: colors.verifiedText }}>{amount(event.cached_tokens)}</td><td className="px-5 py-4 text-right font-mono font-semibold tabular-nums">{amount(tokenTotal(event))}</td><td className="px-5 py-4">{event.origin.startsWith('native') || event.origin.startsWith('adapter') ? <span style={{ color: colors.verifiedText }}>{event.origin.startsWith('native') ? t('memory.usage.originLog') : t('memory.usage.originReported')}</span> : <span className="text-amber-600 dark:text-amber-400">{t('memory.usage.originEstimated')}</span>}</td></tr>)}</tbody></table></div></>
}
