import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent } from 'react'
import { save } from '@tauri-apps/plugin-dialog'
import { useTranslation } from 'react-i18next'
import {
  BookmarkCheck,
  ChevronDown,
  Compass,
  Download,
  ExternalLink,
  Loader2,
  Pencil,
  Search,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import { useConfirmDialog } from '../../components/ConfirmDialog'
import { formatLocalDateTime } from '../../lib/dateTime'
import { MemoryMarkdown } from '../../components/MemoryMarkdown'
import type { PlazaCardPreview, PlazaInstalledCard } from '../../types/plaza'
import { plazaApi } from './api'
import { PlazaAcquireDialog } from './PlazaAcquireDialog'
import {
  plazaCardClass,
  plazaDangerSmBtnClass,
  plazaEmptyClass,
  plazaFilterChipClass,
  plazaInputClass,
  plazaNoticeErrorClass,
  plazaNoticeSuccessClass,
  plazaPrimarySmBtnClass,
  plazaSecondarySmBtnClass,
} from './styles'

const MAX_CARD_BYTES = 256 * 1024

function LibrarySkeleton() {
  return (
    <div className="space-y-3" aria-busy="true">
      {Array.from({ length: 3 }, (_, index) => (
        <div key={index} className={`${plazaCardClass} animate-pulse p-4`}>
          <div className="flex items-start justify-between gap-4">
            <div className="flex-1 space-y-2">
              <div className="h-4 w-1/3 rounded bg-[var(--app-layer)]" />
              <div className="h-3.5 w-2/3 rounded bg-[var(--app-layer)]" />
            </div>
            <div className="flex gap-2">
              <div className="h-7 w-20 rounded bg-[var(--app-layer)]" />
              <div className="h-7 w-16 rounded bg-[var(--app-layer)]" />
            </div>
          </div>
          <div className="mt-3 flex gap-2">
            <div className="h-4 w-16 rounded bg-[var(--app-layer)]" />
            <div className="h-4 w-20 rounded bg-[var(--app-layer)]" />
          </div>
        </div>
      ))}
    </div>
  )
}

/** 「已获取」视图：管理本机已获取的卡片，支持搜索/主题筛选、拖拽导入、详情复用、导出与卸载。 */
export function PlazaLibrary({
  libraryVersion,
  onLibraryMutated,
  onGoDiscover,
  onEditCard,
  onOpenSkills,
}: {
  libraryVersion: number
  onLibraryMutated: () => void
  onGoDiscover: () => void
  onEditCard: (card: PlazaInstalledCard) => void
  onOpenSkills?: () => void
}) {
  const { t } = useTranslation()
  const [cards, setCards] = useState<PlazaInstalledCard[] | null>(null)
  const [query, setQuery] = useState('')
  const [topicFilter, setTopicFilter] = useState<string>('all')
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({})
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [preview, setPreview] = useState<{ raw: string; data: PlazaCardPreview } | null>(null)
  const [importing, setImporting] = useState(false)
  const [openingId, setOpeningId] = useState<string | null>(null)
  const [exportingId, setExportingId] = useState<string | null>(null)
  const [removingId, setRemovingId] = useState<string | null>(null)
  const [dragging, setDragging] = useState(false)
  const fileInput = useRef<HTMLInputElement>(null)
  const { confirm, confirmDialog } = useConfirmDialog()

  const load = useCallback(async () => {
    try {
      setCards(await plazaApi.cardList())
    } catch (cause) {
      setError(t('plaza.libraryLoadFailed', { error: String(cause) }))
    }
  }, [t])

  useEffect(() => { void load() }, [load, libraryVersion])

  useEffect(() => {
    if (!notice) return
    const timer = setTimeout(() => setNotice(null), 5000)
    return () => clearTimeout(timer)
  }, [notice])

  const allTopics = useMemo(() => {
    const map = new Map<string, string>()
    for (const card of cards ?? []) {
      for (const topic of card.topics) map.set(topic.id, topic.name)
    }
    return Array.from(map.entries()).map(([id, name]) => ({ id, name }))
  }, [cards])

  const totalMemories = useMemo(
    () => (cards ?? []).reduce((sum, card) => sum + card.memory_count, 0),
    [cards],
  )

  const filteredCards = useMemo(() => {
    const list = cards ?? []
    const needle = query.trim().toLowerCase()
    return list.filter((card) => {
      if (topicFilter !== 'all' && !card.topics.some((topic) => topic.id === topicFilter)) return false
      if (!needle) return true
      const haystack = [
        card.title,
        card.summary,
        card.when_to_use,
        card.author_name ?? '',
        ...card.topics.map((topic) => topic.name),
      ].join(' ').toLowerCase()
      return haystack.includes(needle)
    })
  }, [cards, query, topicFilter])

  async function importFile(file: File) {
    setError(null)
    setNotice(null)
    if (file.size > MAX_CARD_BYTES) {
      setError(t('plaza.cardTooLarge'))
      return
    }
    setImporting(true)
    try {
      const raw = await file.text()
      const data = await plazaApi.cardPreview(raw)
      setPreview({ raw, data })
    } catch (cause) {
      setError(t('plaza.importFailed', { error: String(cause) }))
    } finally {
      setImporting(false)
      if (fileInput.current) fileInput.current.value = ''
    }
  }

  async function openAcquire(card: PlazaInstalledCard) {
    if (!card.card_json || openingId) return
    setOpeningId(card.card_id)
    setError(null)
    try {
      const data = await plazaApi.cardPreview(card.card_json)
      setPreview({ raw: card.card_json, data })
    } catch (cause) {
      setError(t('plaza.catalogPreviewFailed', { error: String(cause) }))
    } finally {
      setOpeningId(null)
    }
  }

  async function exportCard(card: PlazaInstalledCard) {
    if (!card.card_json || exportingId) return
    setExportingId(card.card_id)
    setError(null)
    setNotice(null)
    try {
      const path = await save({
        defaultPath: `${card.card_id}.json`,
        filters: [{ name: t('plaza.cardFilter'), extensions: ['json'] }],
      })
      if (!path) return
      const savedPath = await plazaApi.exportCard(path, card.card_json)
      setNotice(t('plaza.exported', { path: savedPath }))
    } catch (cause) {
      setError(t('plaza.exportFailed', { error: String(cause) }))
    } finally {
      setExportingId(null)
    }
  }

  async function uninstall(card: PlazaInstalledCard) {
    const published = card.published
    const confirmed = await confirm({
      title: t(published ? 'plaza.deleteTitle' : 'plaza.uninstallTitle', { title: card.title }),
      message: t(published ? 'plaza.deleteMessage' : 'plaza.uninstallMessage', { count: card.memory_count }),
      confirmLabel: t(published ? 'plaza.delete' : 'plaza.uninstall'),
      tone: 'danger',
    })
    if (!confirmed) return
    setRemovingId(card.card_id)
    setError(null)
    setNotice(null)
    try {
      if (published) {
        try { await plazaApi.onlineDelete(card.card_id) } catch { /* 离线时仍删除本机卡片 */ }
      }
      const removed = await plazaApi.cardUninstall(card.card_id)
      setNotice(t(published ? 'plaza.deleted' : 'plaza.uninstalled', { title: card.title, count: removed }))
      onLibraryMutated()
      await load()
    } catch (cause) {
      setError(t('plaza.uninstallFailed', { error: String(cause) }))
    } finally {
      setRemovingId(null)
    }
  }

  function installed(card: PlazaInstalledCard) {
    setPreview(null)
    setNotice(t('plaza.installedNotice', { title: card.title, count: card.memory_count }))
    onLibraryMutated()
    void load()
  }

  function handleDragOver(event: DragEvent<HTMLDivElement>) {
    if (Array.from(event.dataTransfer.types).includes('Files')) {
      event.preventDefault()
      setDragging(true)
    }
  }

  function handleDragLeave(event: DragEvent<HTMLDivElement>) {
    if (event.currentTarget === event.target) setDragging(false)
  }

  function handleDrop(event: DragEvent<HTMLDivElement>) {
    event.preventDefault()
    setDragging(false)
    const file = event.dataTransfer.files?.[0]
    if (file) void importFile(file)
  }

  const hasFilters = Boolean(query.trim() || topicFilter !== 'all')

  return (
    <div
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
      className={`relative w-full space-y-4 rounded-lg transition ${
        dragging ? 'ring-2 ring-[var(--app-accent)] ring-offset-4 ring-offset-[var(--app-canvas)]' : ''
      }`}
    >
      {dragging && (
        <div className="pointer-events-none fixed inset-0 z-30 flex items-center justify-center bg-black/25 backdrop-blur-[1px]">
          <div className="rounded-xl border border-[var(--app-accent)] bg-[var(--app-surface)] px-6 py-4 text-sm font-medium text-[var(--app-text)] shadow-lg">
            {t('plaza.dropRelease')}
          </div>
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0 flex-1 space-y-0.5">
          <p className="text-sm text-[var(--app-secondary)]">{t('plaza.libraryIntro')}</p>
          {cards && cards.length > 0 && (
            <p className="text-xs tabular-nums text-[var(--app-secondary)]">
              {t('plaza.libraryStats', { cards: cards.length, memories: totalMemories })}
            </p>
          )}
        </div>
        <input
          ref={fileInput}
          type="file"
          accept=".json,application/json"
          className="hidden"
          onChange={(event) => { const file = event.target.files?.[0]; if (file) void importFile(file) }}
        />
        <button type="button" onClick={() => fileInput.current?.click()} disabled={importing} className={plazaSecondarySmBtnClass}>
          {importing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Upload className="h-3.5 w-3.5" />}
          <span>{t(importing ? 'plaza.importing' : 'plaza.importCard')}</span>
        </button>
      </div>

      {cards && cards.length > 0 && (
        <div className="flex flex-wrap items-center gap-2.5">
          <div className="relative min-w-[15rem] flex-1 max-w-md">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-[var(--app-secondary)]" aria-hidden="true" />
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={t('plaza.librarySearchPlaceholder')}
              aria-label={t('plaza.librarySearchPlaceholder')}
              className={`${plazaInputClass} !py-1.5 !pl-8 ${query ? '!pr-8' : ''}`}
            />
            {query && (
              <button
                type="button"
                onClick={() => setQuery('')}
                aria-label={t('plaza.clearSearch')}
                className="absolute right-1.5 top-1/2 inline-flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
          {allTopics.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label={t('plaza.topicsTitle')}>
              <button
                type="button"
                aria-pressed={topicFilter === 'all'}
                onClick={() => setTopicFilter('all')}
                className={plazaFilterChipClass(topicFilter === 'all')}
              >
                {t('plaza.libraryFilterAll')}
              </button>
              {allTopics.map((topic) => (
                <button
                  key={topic.id}
                  type="button"
                  aria-pressed={topicFilter === topic.id}
                  onClick={() => setTopicFilter(topicFilter === topic.id ? 'all' : topic.id)}
                  className={plazaFilterChipClass(topicFilter === topic.id)}
                >
                  {topic.name}
                </button>
              ))}
            </div>
          )}
        </div>
      )}

      {notice && (
        <div role="status" className={plazaNoticeSuccessClass}>
          <span>{notice}</span>
          <button
            type="button"
            onClick={() => setNotice(null)}
            aria-label={t('plaza.dismissNotice')}
            className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded opacity-70 hover:opacity-100"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}
      {error && (
        <div role="alert" className={plazaNoticeErrorClass}>
          <span className="break-all">{error}</span>
          <button
            type="button"
            onClick={() => setError(null)}
            aria-label={t('plaza.dismissNotice')}
            className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded opacity-70 hover:opacity-100"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {cards === null ? (
        !error && <LibrarySkeleton />
      ) : cards.length === 0 ? (
        <div className={plazaEmptyClass}>
          <BookmarkCheck className="h-9 w-9 text-[var(--app-secondary)]/55" aria-hidden="true" />
          <div className="space-y-1">
            <p className="text-sm font-medium text-[var(--app-text)]">{t('plaza.libraryEmpty')}</p>
            <p className="text-xs text-[var(--app-secondary)]">{t('plaza.dropImportHint')}</p>
          </div>
          <div className="mt-1 flex flex-wrap items-center justify-center gap-2">
            <button type="button" onClick={onGoDiscover} className={plazaPrimarySmBtnClass}>
              <Compass className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{t('plaza.goDiscover')}</span>
            </button>
            <button type="button" onClick={() => fileInput.current?.click()} disabled={importing} className={plazaSecondarySmBtnClass}>
              <Upload className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{t('plaza.importCard')}</span>
            </button>
          </div>
        </div>
      ) : filteredCards.length === 0 ? (
        <div className={plazaEmptyClass}>
          <Search className="h-7 w-7 text-[var(--app-secondary)]/55" aria-hidden="true" />
          <p className="text-sm text-[var(--app-secondary)]">{t('plaza.libraryNoMatch')}</p>
          {hasFilters && (
            <button
              type="button"
              onClick={() => { setQuery(''); setTopicFilter('all') }}
              className={plazaSecondarySmBtnClass}
            >
              {t('plaza.clearFilter')}
            </button>
          )}
        </div>
      ) : (
        <ul className="space-y-3">
          {filteredCards.map((card) => {
            const expanded = Boolean(expandedIds[card.card_id])
            return (
              <li key={card.card_id} className={`${plazaCardClass} p-4`}>
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <h3 className="flex flex-wrap items-center gap-2 text-[15px] font-semibold text-[var(--app-text)]">
                      <span className="break-words">{card.title}</span>
                      <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-[var(--app-secondary)]">
                        {t('plaza.version', { version: card.version })}
                      </span>
                      {card.published && (
                        <span className="rounded-full bg-[var(--app-accent-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--app-accent)]">
                          {t('plaza.publishedBadge')}
                        </span>
                      )}
                    </h3>
                    {card.summary && (
                      <p className="mt-1 text-sm leading-relaxed text-[var(--app-secondary)]">{card.summary}</p>
                    )}
                    {card.when_to_use && (
                      <p className="mt-1 text-xs text-[var(--app-secondary)]">{t('plaza.whenToUse', { text: card.when_to_use })}</p>
                    )}
                  </div>

                  <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                    {card.card_json && (
                      <button
                        type="button"
                        onClick={() => { void openAcquire(card) }}
                        disabled={openingId === card.card_id}
                        className={plazaSecondarySmBtnClass}
                      >
                        {openingId === card.card_id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <ExternalLink className="h-3.5 w-3.5" />}
                        <span>{t('plaza.reacquire')}</span>
                      </button>
                    )}
                    {card.published && (
                      <button
                        type="button"
                        onClick={() => onEditCard(card)}
                        className={plazaSecondarySmBtnClass}
                      >
                        <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
                        <span>{t('plaza.edit')}</span>
                      </button>
                    )}
                    {card.card_json && (
                      <button
                        type="button"
                        onClick={() => { void exportCard(card) }}
                        disabled={exportingId === card.card_id}
                        className={plazaSecondarySmBtnClass}
                        title={t('plaza.exportCard')}
                      >
                        {exportingId === card.card_id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Download className="h-3.5 w-3.5" />}
                        <span>{t('plaza.exportAction')}</span>
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={() => { void uninstall(card) }}
                      disabled={removingId === card.card_id}
                      className={plazaDangerSmBtnClass}
                    >
                      {removingId === card.card_id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Trash2 className="h-3.5 w-3.5" />}
                      <span>{t(card.published ? 'plaza.delete' : 'plaza.uninstall')}</span>
                    </button>
                  </div>
                </div>

                {card.body_md.trim() && (
                  <div className="mt-3">
                    <button
                      type="button"
                      aria-expanded={expanded}
                      onClick={() => setExpandedIds((current) => ({ ...current, [card.card_id]: !expanded }))}
                      className="inline-flex items-center gap-1 text-xs font-medium text-[var(--app-secondary)] transition hover:text-[var(--app-text)]"
                    >
                      <ChevronDown className={`h-3.5 w-3.5 transition-transform ${expanded ? 'rotate-180' : ''}`} aria-hidden="true" />
                      <span>{t('plaza.readBody')}</span>
                    </button>
                    {expanded && (
                      <div className="mt-2 max-h-80 overflow-y-auto rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3.5 py-3">
                        <MemoryMarkdown content={card.body_md} />
                      </div>
                    )}
                  </div>
                )}

                <div className="mt-3 flex flex-wrap items-center gap-2 border-t border-[var(--app-stroke)] pt-2.5 text-xs text-[var(--app-secondary)]">
                  <span className="rounded bg-amber-500/15 px-1.5 py-0.5 font-medium text-amber-800 dark:text-amber-200">
                    {t('plaza.memoryBadge')}
                  </span>
                  {card.topics.map((topic) => (
                    <button
                      key={topic.id}
                      type="button"
                      onClick={() => setTopicFilter(topicFilter === topic.id ? 'all' : topic.id)}
                      className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-medium text-[var(--app-accent)] transition hover:opacity-80"
                    >
                      {topic.name}
                    </button>
                  ))}
                  <span className="tabular-nums">
                    {card.memory_count < card.item_count
                      ? t('plaza.memoryPartial', { count: card.memory_count, total: card.item_count })
                      : t('plaza.memoryCount', { count: card.memory_count })}
                  </span>
                  {card.author_name && <span>· {t('plaza.byAuthor', { name: card.author_name })}</span>}
                  {card.license && <span>· {t('plaza.license', { license: card.license })}</span>}
                  <span className="ml-auto tabular-nums">{t('plaza.acquiredAt', { time: formatLocalDateTime(card.updated_at) })}</span>
                </div>
              </li>
            )
          })}
        </ul>
      )}

      {preview && (
        <PlazaAcquireDialog
          preview={preview.data}
          raw={preview.raw}
          onClose={() => setPreview(null)}
          onInstalled={installed}
          onOpenSkills={onOpenSkills}
        />
      )}
      {confirmDialog}
    </div>
  )
}
