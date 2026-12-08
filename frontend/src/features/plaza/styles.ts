/**
 * 蜂巢广场共享的 Fluent 控件样式：统一使用 --app-* 语义令牌，
 * 保证 light / dark / hive-light / hive-dark 四套主题下的层次、边框与对比度一致。
 */

export const plazaInputClass =
  'w-full min-w-0 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-2 text-sm text-[var(--app-text)] placeholder:text-[var(--app-secondary)]/75 outline-none transition focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-50'

export const plazaPrimaryBtnClass =
  'inline-flex items-center justify-center gap-1.5 rounded-md bg-blue-600 px-3.5 py-2 text-sm font-medium text-white transition hover:bg-blue-700 disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--app-focus)]'

export const plazaPrimarySmBtnClass =
  'inline-flex items-center justify-center gap-1.5 rounded-md bg-blue-600 px-3 py-1.5 text-xs font-medium text-white transition hover:bg-blue-700 disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--app-focus)]'

export const plazaSecondaryBtnClass =
  'inline-flex items-center justify-center gap-1.5 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-2 text-sm font-medium text-[var(--app-text)] transition hover:bg-[var(--app-hover)] disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-[var(--app-focus)]'

export const plazaSecondarySmBtnClass =
  'inline-flex items-center justify-center gap-1.5 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--app-text)] transition hover:bg-[var(--app-hover)] disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-[var(--app-focus)]'

export const plazaDangerSmBtnClass =
  'inline-flex items-center justify-center gap-1.5 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--app-secondary)] transition hover:border-red-300 hover:bg-red-50 hover:text-red-700 disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] dark:hover:border-red-900/70 dark:hover:bg-red-950/40 dark:hover:text-red-300'

export const plazaGhostBtnClass =
  'inline-flex items-center justify-center gap-1.5 rounded-md px-2.5 py-1.5 text-xs font-medium text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-[var(--app-focus)]'

export const plazaCardClass =
  'rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] transition-colors'

export const plazaCardInteractiveClass =
  'rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] transition hover:border-[var(--app-control-bottom)]'

export const plazaSegmentedTrackClass =
  'inline-flex items-center gap-0.5 rounded-md border border-[var(--app-stroke)] bg-[var(--app-layer)] p-0.5'

export function plazaSegmentedItemClass(active: boolean) {
  return `inline-flex items-center justify-center gap-1.5 rounded-[5px] px-3 py-1.5 text-xs font-medium transition focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] ${
    active
      ? 'bg-[var(--app-surface)] text-[var(--app-text)] shadow-xs ring-1 ring-[var(--app-stroke)]'
      : 'text-[var(--app-secondary)] hover:text-[var(--app-text)]'
  }`
}

export function plazaFilterChipClass(active: boolean) {
  return `inline-flex items-center gap-1 rounded-full border px-2.5 py-1 text-xs font-medium transition focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-40 ${
    active
      ? 'border-blue-600 bg-blue-600 text-white'
      : 'border-[var(--app-control-stroke)] bg-[var(--app-surface)] text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]'
  }`
}

export const plazaNoticeSuccessClass =
  'flex items-center justify-between gap-3 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-sm text-emerald-800 dark:text-emerald-200'

export const plazaNoticeWarningClass =
  'flex items-start justify-between gap-3 rounded-lg border border-amber-500/30 bg-amber-500/10 px-3.5 py-2.5 text-sm text-amber-900 dark:text-amber-100'

export const plazaNoticeErrorClass =
  'flex items-start justify-between gap-3 rounded-lg border border-red-500/30 bg-red-500/10 px-3.5 py-2.5 text-sm text-red-800 dark:text-red-200'

export const plazaNoticeInfoClass =
  'flex items-center justify-between gap-3 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-accent-soft)] px-3.5 py-2.5 text-sm text-[var(--app-text)]'

export const plazaEmptyClass =
  'flex flex-col items-center justify-center gap-3 rounded-lg border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-6 py-12 text-center'
