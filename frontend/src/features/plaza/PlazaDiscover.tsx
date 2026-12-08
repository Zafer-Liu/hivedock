import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  ArrowUpRight,
  Bookmark,
  Check,
  Compass,
  Loader2,
  LogIn,
  MessageCircle,
  RefreshCw,
  Search,
  Send,
  Sparkles,
  ThumbsUp,
  Trash2,
  Users,
  X,
} from 'lucide-react'
import { formatLocalDateTime } from '../../lib/dateTime'
import type {
  HivePlazaAccount,
  PlazaCardPreview,
  PlazaCatalog,
  PlazaCatalogItem,
  PlazaComment,
  PlazaInstalledCard,
} from '../../types/plaza'
import { plazaApi } from './api'
import { CardColumns } from './CardColumns'
import { Pager, PAGE_SIZE } from './Pager'
import { PlazaAcquireDialog } from './PlazaAcquireDialog'
import { PlazaOfficialSkills } from './PlazaOfficialSkills'
import {
  plazaCardClass,
  plazaCardInteractiveClass,
  plazaEmptyClass,
  plazaGhostBtnClass,
  plazaInputClass,
  plazaNoticeErrorClass,
  plazaNoticeSuccessClass,
  plazaSecondarySmBtnClass,
  plazaSegmentedItemClass,
  plazaSegmentedTrackClass,
} from './styles'

function interactionClass(active: boolean) {
  return `inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs font-medium tabular-nums transition focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] disabled:opacity-45 ${
    active
      ? 'bg-[var(--app-accent-soft)] text-[var(--app-accent)]'
      : 'text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]'
  }`
}

/** 把 Markdown 正文压成一段可读摘要：去掉代码块、图片、链接地址与强调符号。 */
function plainExcerpt(markdown: string, maxChars: number) {
  const text = markdown
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, ' ')
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/`([^`]*)`/g, '$1')
    .replace(/^\s{0,3}#{1,6}\s+/gm, '')
    .replace(/^\s*(>|[-*+]|\d+\.)\s+/gm, '')
    .replace(/[*_~|]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  return text.length > maxChars ? `${text.slice(0, maxChars)}…` : text
}

function cardExcerpt(item: PlazaCatalogItem) {
  if (item.summary.trim()) return item.summary
  try {
    return plainExcerpt(String(JSON.parse(item.card_json)?.body_md ?? ''), 200)
  } catch {
    return ''
  }
}

function authorInitial(name: string) {
  const trimmed = name.trim()
  return trimmed ? Array.from(trimmed)[0].toUpperCase() : '?'
}

function CommunitySkeletonGrid() {
  return (
    <div className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3" aria-busy="true">
      {Array.from({ length: 6 }, (_, index) => (
        <div key={index} className={`${plazaCardClass} animate-pulse p-4`}>
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <div className="h-5 w-5 rounded-full bg-[var(--app-layer)]" />
              <div className="h-3.5 w-20 rounded bg-[var(--app-layer)]" />
            </div>
            <div className="h-4 w-10 rounded-full bg-[var(--app-layer)]" />
          </div>
          <div className="mt-3 h-4 w-3/4 rounded bg-[var(--app-layer)]" />
          <div className="mt-2.5 space-y-2">
            <div className="h-3 w-full rounded bg-[var(--app-layer)]" />
            <div className="h-3 w-5/6 rounded bg-[var(--app-layer)]" />
            <div className="h-3 w-2/3 rounded bg-[var(--app-layer)]" />
          </div>
          <div className="mt-4 flex items-center justify-between border-t border-[var(--app-stroke)] pt-3">
            <div className="flex gap-2">
              <div className="h-5 w-10 rounded bg-[var(--app-layer)]" />
              <div className="h-5 w-10 rounded bg-[var(--app-layer)]" />
              <div className="h-5 w-10 rounded bg-[var(--app-layer)]" />
            </div>
            <div className="h-3.5 w-16 rounded bg-[var(--app-layer)]" />
          </div>
        </div>
      ))}
    </div>
  )
}

/** 「发现」视图：社区卡片与官方技能两个来源，均为卡片流；社区卡片支持点赞、收藏与评论。 */
export function PlazaDiscover({
  account,
  accountKey,
  libraryVersion,
  onLibraryMutated,
  onOpenSignIn,
  onOpenSkills,
  onPageChange,
}: {
  account: HivePlazaAccount | null
  accountKey: string
  libraryVersion: number
  onLibraryMutated: () => void
  onOpenSignIn: () => void
  onOpenSkills?: () => void
  onPageChange?: () => void
}) {
  const { t } = useTranslation()
  const [source, setSource] = useState<'community' | 'official'>('community')
  const [query, setQuery] = useState('')
  const [catalog, setCatalog] = useState<PlazaCatalog | null>(null)
  const [installedMap, setInstalledMap] = useState<Record<string, PlazaInstalledCard>>({})
  const [loading, setLoading] = useState(true)
  const [openingId, setOpeningId] = useState<string | null>(null)
  const [actingKey, setActingKey] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [install, setInstall] = useState<{ raw: string; preview: PlazaCardPreview } | null>(null)
  const [openComments, setOpenComments] = useState<string | null>(null)
  const [comments, setComments] = useState<PlazaComment[]>([])
  const [commentsLoading, setCommentsLoading] = useState(false)
  const [draft, setDraft] = useState('')
  const [commentBusy, setCommentBusy] = useState(false)
  const [commentError, setCommentError] = useState<string | null>(null)
  /** 已提交的搜索词；输入框里的字在提交后才生效。 */
  const [keyword, setKeyword] = useState('')
  const [page, setPage] = useState(1)
  /** 刷新与重复搜索都靠它触发重新取数。 */
  const [reload, setReload] = useState(0)
  const sequence = useRef(0)

  // 读取本机已获取卡片索引，用于在社区卡片上展示「已获取 / 有更新」状态。
  useEffect(() => {
    let cancelled = false
    plazaApi.cardList()
      .then((list) => {
        if (cancelled) return
        const next: Record<string, PlazaInstalledCard> = {}
        for (const card of list) next[card.card_id] = card
        setInstalledMap(next)
      })
      .catch(() => { /* 本地索引失败不影响在线浏览 */ })
    return () => { cancelled = true }
  }, [libraryVersion])

  /** 一次取一页。翻页、搜索、切换账号与刷新都集中在这里取数。 */
  useEffect(() => {
    const ticket = ++sequence.current
    setLoading(true)
    setError(null)
    setOpenComments(null)
    plazaApi.onlineCatalog(keyword, PAGE_SIZE, (page - 1) * PAGE_SIZE)
      .then((next) => {
        if (ticket !== sequence.current) return
        const pages = Math.max(1, Math.ceil(next.total / PAGE_SIZE))
        if (page > pages) {
          setPage(pages)
          return
        }
        setCatalog(next)
      })
      .catch((cause) => {
        if (ticket === sequence.current) setError(t('plaza.catalogFailed', { error: String(cause) }))
      })
      .finally(() => {
        if (ticket === sequence.current) setLoading(false)
      })
  }, [keyword, page, reload, accountKey, t])

  useEffect(() => {
    if (!notice) return
    const timer = setTimeout(() => setNotice(null), 5000)
    return () => clearTimeout(timer)
  }, [notice])

  function patchItem(cardId: string, patch: Partial<PlazaCatalogItem>) {
    setCatalog((current) => current && ({
      ...current,
      items: current.items.map((item) => item.id === cardId ? { ...item, ...patch } : item),
    }))
  }

  async function preview(itemId: string) {
    const item = catalog?.items.find((candidate) => candidate.id === itemId)
    if (!item || openingId) return
    setOpeningId(itemId)
    setError(null)
    setNotice(null)
    try {
      setInstall({ raw: item.card_json, preview: await plazaApi.cardPreview(item.card_json) })
    } catch (cause) {
      setError(t('plaza.catalogPreviewFailed', { error: String(cause) }))
    } finally {
      setOpeningId(null)
    }
  }

  async function toggleLike(item: PlazaCatalogItem) {
    if (account && !account.signed_in) {
      onOpenSignIn()
      return
    }
    const key = `like:${item.id}`
    if (actingKey === key) return
    setActingKey(key)
    setError(null)
    try {
      const result = await plazaApi.onlineLike(item.id, !item.liked)
      patchItem(item.id, { liked: result.liked, likes: result.likes })
    } catch (cause) {
      setError(String(cause))
    } finally {
      setActingKey(null)
    }
  }

  async function toggleFavorite(item: PlazaCatalogItem) {
    if (account && !account.signed_in) {
      onOpenSignIn()
      return
    }
    const key = `fav:${item.id}`
    if (actingKey === key) return
    setActingKey(key)
    setError(null)
    try {
      const result = await plazaApi.onlineFavorite(item.id, !item.favorited)
      patchItem(item.id, { favorited: result.favorited, favorites: result.favorites })
    } catch (cause) {
      setError(String(cause))
    } finally {
      setActingKey(null)
    }
  }

  async function openCommentsFor(item: PlazaCatalogItem) {
    if (openComments === item.id) {
      setOpenComments(null)
      return
    }
    setOpenComments(item.id)
    setComments([])
    setDraft('')
    setCommentError(null)
    setCommentsLoading(true)
    try {
      setComments(await plazaApi.onlineComments(item.id))
    } catch (cause) {
      setCommentError(t('plaza.commentsLoadFailed', { error: String(cause) }))
    } finally {
      setCommentsLoading(false)
    }
  }

  async function sendComment(item: PlazaCatalogItem) {
    if (account && !account.signed_in) {
      onOpenSignIn()
      return
    }
    const content = draft.trim()
    if (!content || commentBusy) return
    setCommentBusy(true)
    setCommentError(null)
    try {
      const comment = await plazaApi.onlineComment(item.id, content)
      setComments((current) => [...current, comment])
      setDraft('')
      patchItem(item.id, { comments: item.comments + 1 })
    } catch (cause) {
      setCommentError(t('plaza.commentFailed', { error: String(cause) }))
    } finally {
      setCommentBusy(false)
    }
  }

  async function removeComment(item: PlazaCatalogItem, comment: PlazaComment) {
    setCommentError(null)
    try {
      await plazaApi.onlineCommentDelete(item.id, comment.id)
      setComments((current) => current.filter((entry) => entry.id !== comment.id))
      patchItem(item.id, { comments: Math.max(0, item.comments - 1) })
    } catch (cause) {
      setCommentError(t('plaza.commentDeleteFailed', { error: String(cause) }))
    }
  }

  function clearSearch() {
    setQuery('')
    if (keyword) {
      setKeyword('')
      setPage(1)
    }
  }

  function handlePageSelect(nextPage: number) {
    setPage(nextPage)
    onPageChange?.()
  }

  const items = catalog?.items ?? []

  return (
    <div className="w-full space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div role="group" aria-label={t('plaza.discoverSource')} className={plazaSegmentedTrackClass}>
          <button
            type="button"
            aria-pressed={source === 'community'}
            onClick={() => setSource('community')}
            className={plazaSegmentedItemClass(source === 'community')}
          >
            <Users className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{t('plaza.sourceCommunity')}</span>
          </button>
          <button
            type="button"
            aria-pressed={source === 'official'}
            onClick={() => setSource('official')}
            className={plazaSegmentedItemClass(source === 'official')}
          >
            <Sparkles className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{t('plaza.sourceOfficial')}</span>
          </button>
        </div>

        {source === 'community' && (
          <form
            className="flex flex-wrap items-center gap-2"
            onSubmit={(event) => {
              event.preventDefault()
              setKeyword(query.trim())
              setPage(1)
              setReload((value) => value + 1)
            }}
          >
            <div className="relative">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-[var(--app-secondary)]" aria-hidden="true" />
              <input
                value={query}
                onChange={(event) => {
                  const next = event.target.value
                  setQuery(next)
                  if (!next && keyword) {
                    setKeyword('')
                    setPage(1)
                  }
                }}
                placeholder={t('plaza.searchPlaceholder')}
                aria-label={t('plaza.searchPlaceholder')}
                className={`${plazaInputClass} !w-64 !py-1.5 !pl-8 ${query ? '!pr-8' : ''}`}
              />
              {query && (
                <button
                  type="button"
                  onClick={clearSearch}
                  aria-label={t('plaza.clearSearch')}
                  className="absolute right-1.5 top-1/2 inline-flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              )}
            </div>
            <button type="submit" disabled={loading} className={plazaSecondarySmBtnClass}>
              {t('plaza.searchAction')}
            </button>
            <button
              type="button"
              onClick={() => setReload((value) => value + 1)}
              disabled={loading}
              className={`${plazaSecondarySmBtnClass} !px-2`}
              title={t('plaza.refreshCatalog')}
              aria-label={t('plaza.refreshCatalog')}
            >
              <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} />
            </button>
          </form>
        )}
      </div>

      {source === 'official' ? (
        <PlazaOfficialSkills onPageChange={onPageChange} />
      ) : (
        <>
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--app-secondary)]">
            <p>{t('plaza.discoverSubtitle')}</p>
            {catalog && (
              <span className="tabular-nums">{t('plaza.catalogCount', { count: catalog.total })}</span>
            )}
          </div>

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
                onClick={() => setReload((value) => value + 1)}
                className="shrink-0 text-xs font-medium underline underline-offset-2"
              >
                {t('common.reload')}
              </button>
            </div>
          )}

          {loading && !catalog ? (
            <CommunitySkeletonGrid />
          ) : items.length === 0 ? (
            <div className={plazaEmptyClass}>
              <Compass className="h-8 w-8 text-[var(--app-secondary)]/60" aria-hidden="true" />
              <p className="text-sm text-[var(--app-secondary)]">{t('plaza.catalogEmpty')}</p>
              {keyword && (
                <button type="button" onClick={clearSearch} className={plazaSecondarySmBtnClass}>
                  {t('plaza.clearFilter')}
                </button>
              )}
            </div>
          ) : (
            <>
              <div className={loading ? 'opacity-65 transition-opacity' : ''}>
                <CardColumns
                  items={items}
                  getKey={(item) => item.id}
                  minWidth={310}
                  maxColumns={4}
                  estimate={(item) => 190 + Math.min(cardExcerpt(item).length, 220) / 16 * 22}
                  renderItem={(item) => {
                    const excerpt = cardExcerpt(item)
                    const installed = installedMap[item.id]
                    const hasUpdate = Boolean(
                      installed && (item.version > installed.version || (item.content_sha256 && installed.content_sha256 && item.content_sha256 !== installed.content_sha256 && item.version >= installed.version)),
                    )
                    const isOpening = openingId === item.id
                    const isCommentsOpen = openComments === item.id

                    return (
                      <article className={`${plazaCardInteractiveClass} group flex flex-col p-4`}>
                        <button
                          type="button"
                          onClick={() => { void preview(item.id) }}
                          disabled={!!openingId}
                          className="rounded-md text-left focus-visible:outline-2 focus-visible:outline-[var(--app-focus)]"
                          title={t('plaza.openCard')}
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <span className="inline-flex min-w-0 items-center gap-1.5">
                              <span
                                className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-[var(--app-layer)] text-[11px] font-semibold text-[var(--app-secondary)]"
                                aria-hidden="true"
                              >
                                {authorInitial(item.author_name || t('plaza.anonymous'))}
                              </span>
                              <span className="truncate text-xs text-[var(--app-secondary)]">
                                {item.author_name || t('plaza.anonymous')}
                              </span>
                              <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-[var(--app-secondary)]">
                                {t('plaza.version', { version: item.version })}
                              </span>
                            </span>
                            {installed && (
                              <span className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium ${
                                hasUpdate
                                  ? 'bg-amber-500/15 text-amber-800 dark:text-amber-200'
                                  : 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                              }`}>
                                <Check className="h-3 w-3" aria-hidden="true" />
                                {t(hasUpdate ? 'plaza.updateAvailableBadge' : 'plaza.acquiredBadge')}
                              </span>
                            )}
                          </div>

                          <h3 className="mt-2.5 flex items-start justify-between gap-2 break-words text-[15px] font-semibold leading-snug text-[var(--app-text)] transition-colors group-hover:text-[var(--app-accent)]">
                            <span className="min-w-0 flex-1">{item.title}</span>
                            {isOpening && <Loader2 className="mt-0.5 h-4 w-4 shrink-0 animate-spin text-[var(--app-accent)]" />}
                          </h3>

                          {excerpt && (
                            <p className="mt-2 line-clamp-4 text-[13px] leading-relaxed text-[var(--app-secondary)]">
                              {excerpt}
                            </p>
                          )}
                        </button>

                        <div className="mt-3.5 flex flex-wrap items-center justify-between gap-2 border-t border-[var(--app-stroke)] pt-2.5">
                          <div className="flex items-center gap-0.5">
                            <button
                              type="button"
                              aria-pressed={item.liked}
                              disabled={actingKey === `like:${item.id}`}
                              onClick={() => { void toggleLike(item) }}
                              className={interactionClass(item.liked)}
                              title={t(item.liked ? 'plaza.unlike' : 'plaza.like')}
                            >
                              <ThumbsUp className="h-3.5 w-3.5" fill={item.liked ? 'currentColor' : 'none'} aria-hidden="true" />
                              <span>{item.likes}</span>
                            </button>
                            <button
                              type="button"
                              aria-pressed={item.favorited}
                              disabled={actingKey === `fav:${item.id}`}
                              onClick={() => { void toggleFavorite(item) }}
                              className={interactionClass(item.favorited)}
                              title={t(item.favorited ? 'plaza.unfavorite' : 'plaza.favorite')}
                            >
                              <Bookmark className="h-3.5 w-3.5" fill={item.favorited ? 'currentColor' : 'none'} aria-hidden="true" />
                              <span>{item.favorites}</span>
                            </button>
                            <button
                              type="button"
                              aria-pressed={isCommentsOpen}
                              onClick={() => { void openCommentsFor(item) }}
                              className={interactionClass(isCommentsOpen)}
                              title={t('plaza.commentAction')}
                            >
                              <MessageCircle className="h-3.5 w-3.5" aria-hidden="true" />
                              <span>{item.comments}</span>
                            </button>
                          </div>

                          <div className="flex items-center gap-2">
                            <span className="text-[11px] tabular-nums text-[var(--app-secondary)]" title={t('plaza.updatedAtLabel', { time: formatLocalDateTime(item.updated_at) })}>
                              {formatLocalDateTime(item.updated_at).split(' ')[0]}
                            </span>
                            <button
                              type="button"
                              onClick={() => { void preview(item.id) }}
                              disabled={!!openingId}
                              className="inline-flex items-center gap-0.5 text-xs font-medium text-[var(--app-accent)] hover:underline disabled:opacity-45"
                            >
                              <span>{t('plaza.acquireAction')}</span>
                              <ArrowUpRight className="h-3.5 w-3.5" aria-hidden="true" />
                            </button>
                          </div>
                        </div>

                        {isCommentsOpen && (
                          <div className="mt-3 space-y-2.5 border-t border-[var(--app-stroke)] pt-3">
                            {commentsLoading ? (
                              <div className="flex items-center gap-2 py-2 text-xs text-[var(--app-secondary)]">
                                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                <span>{t('plaza.commentsLoading')}</span>
                              </div>
                            ) : comments.length === 0 ? (
                              <p className="py-1 text-xs text-[var(--app-secondary)]">{t('plaza.commentsEmpty')}</p>
                            ) : (
                              <ul className="max-h-56 space-y-2 overflow-y-auto pr-1">
                                {comments.map((comment) => (
                                  <li key={comment.id} className="rounded-md border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2 text-xs">
                                    <div className="flex items-center justify-between gap-2 text-[11px] text-[var(--app-secondary)]">
                                      <span className="truncate font-medium text-[var(--app-text)]">
                                        {comment.author_name || t('plaza.anonymous')}
                                        <span className="ml-1.5 font-normal text-[var(--app-secondary)]">
                                          {formatLocalDateTime(comment.created_at)}
                                        </span>
                                      </span>
                                      {comment.mine && (
                                        <button
                                          type="button"
                                          onClick={() => { void removeComment(item, comment) }}
                                          title={t('plaza.deleteComment')}
                                          aria-label={t('plaza.deleteComment')}
                                          className="inline-flex shrink-0 items-center gap-1 text-red-600 hover:underline dark:text-red-300"
                                        >
                                          <Trash2 className="h-3 w-3" aria-hidden="true" />
                                          {t('plaza.delete')}
                                        </button>
                                      )}
                                    </div>
                                    <p className="mt-1 whitespace-pre-wrap break-words text-[13px] leading-5 text-[var(--app-text)]">
                                      {comment.content}
                                    </p>
                                  </li>
                                ))}
                              </ul>
                            )}

                            {account && !account.signed_in ? (
                              <div className="flex items-center justify-between gap-2 rounded-md bg-[var(--app-layer)] px-3 py-2 text-xs text-[var(--app-secondary)]">
                                <span>{t('plaza.signInRequiredHint')}</span>
                                <button type="button" onClick={onOpenSignIn} className={`${plazaGhostBtnClass} !text-[var(--app-accent)]`}>
                                  <LogIn className="h-3.5 w-3.5" aria-hidden="true" />
                                  {t('plaza.signInNow')}
                                </button>
                              </div>
                            ) : (
                              <div className="space-y-1">
                                <div className="flex gap-1.5">
                                  <input
                                    value={draft}
                                    onChange={(event) => setDraft(event.target.value)}
                                    onKeyDown={(event) => {
                                      if (event.key === 'Enter' && !event.shiftKey) {
                                        event.preventDefault()
                                        void sendComment(item)
                                      }
                                    }}
                                    maxLength={500}
                                    placeholder={t('plaza.commentPlaceholder')}
                                    aria-label={t('plaza.commentPlaceholder')}
                                    className={`${plazaInputClass} !py-1.5 text-xs`}
                                  />
                                  <button
                                    type="button"
                                    onClick={() => { void sendComment(item) }}
                                    disabled={!draft.trim() || commentBusy}
                                    className={plazaSecondarySmBtnClass}
                                  >
                                    {commentBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Send className="h-3.5 w-3.5" />}
                                    <span>{t(commentBusy ? 'plaza.sendingComment' : 'plaza.sendComment')}</span>
                                  </button>
                                </div>
                                {draft.length > 350 && (
                                  <p className="text-right text-[11px] tabular-nums text-[var(--app-secondary)]">
                                    {draft.length} / 500
                                  </p>
                                )}
                              </div>
                            )}
                            {commentError && (
                              <p role="alert" className="break-all text-xs text-red-700 dark:text-red-300">{commentError}</p>
                            )}
                          </div>
                        )}
                      </article>
                    )
                  }}
                />
              </div>

              <Pager
                page={page}
                pageCount={Math.max(1, Math.ceil((catalog?.total ?? 0) / PAGE_SIZE))}
                busy={loading}
                onChange={handlePageSelect}
              />
            </>
          )}

          {install && (
            <PlazaAcquireDialog
              preview={install.preview}
              raw={install.raw}
              onClose={() => setInstall(null)}
              onOpenSkills={onOpenSkills}
              onInstalled={(card) => {
                setInstall(null)
                onLibraryMutated()
                setNotice(t('plaza.installedNotice', { title: card.title, count: card.memory_count }))
              }}
            />
          )}
        </>
      )}
    </div>
  )
}
