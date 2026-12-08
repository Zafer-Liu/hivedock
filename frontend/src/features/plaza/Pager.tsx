import { useTranslation } from 'react-i18next'
import { ChevronLeft, ChevronRight } from 'lucide-react'
import { plazaSecondarySmBtnClass } from './styles'

/** 广场列表每页条数：社区卡片与官方技能一致。 */
export const PAGE_SIZE = 20

function visiblePages(page: number, pageCount: number): Array<number | 'ellipsis'> {
  if (pageCount <= 7) {
    return Array.from({ length: pageCount }, (_, index) => index + 1)
  }
  const pages: Array<number | 'ellipsis'> = [1]
  const start = Math.max(2, page - 1)
  const end = Math.min(pageCount - 1, page + 1)
  if (start > 2) pages.push('ellipsis')
  for (let current = start; current <= end; current += 1) pages.push(current)
  if (end < pageCount - 1) pages.push('ellipsis')
  pages.push(pageCount)
  return pages
}

/** 列表翻页：上一页 / 页码 / 下一页；只有一页时不占位置。 */
export function Pager({ page, pageCount, busy = false, onChange }: {
  page: number
  pageCount: number
  /** 取下一页期间禁用，避免连点跳页。 */
  busy?: boolean
  onChange: (page: number) => void
}) {
  const { t } = useTranslation()
  if (pageCount <= 1) return null
  const pages = visiblePages(page, pageCount)

  return (
    <nav aria-label={t('plaza.pagination')} className="flex flex-wrap items-center justify-center gap-1.5 pt-2">
      <button
        type="button"
        onClick={() => onChange(page - 1)}
        disabled={busy || page <= 1}
        className={plazaSecondarySmBtnClass}
      >
        <ChevronLeft className="h-3.5 w-3.5" aria-hidden="true" />
        <span>{t('plaza.pagePrev')}</span>
      </button>

      <div className="flex items-center gap-1 px-1">
        {pages.map((entry, index) => entry === 'ellipsis' ? (
          <span key={`ellipsis-${index}`} className="px-1.5 text-xs text-[var(--app-secondary)]" aria-hidden="true">…</span>
        ) : (
          <button
            key={entry}
            type="button"
            disabled={busy}
            aria-current={entry === page ? 'page' : undefined}
            onClick={() => { if (entry !== page) onChange(entry) }}
            className={`inline-flex h-7 min-w-7 items-center justify-center rounded-md px-2 text-xs font-medium tabular-nums transition focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-45 ${
              entry === page
                ? 'bg-blue-600 text-white'
                : 'text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]'
            }`}
          >
            {entry}
          </button>
        ))}
      </div>

      <button
        type="button"
        onClick={() => onChange(page + 1)}
        disabled={busy || page >= pageCount}
        className={plazaSecondarySmBtnClass}
      >
        <span>{t('plaza.pageNext')}</span>
        <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
      </button>
    </nav>
  )
}
