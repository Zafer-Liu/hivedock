import { memo, useCallback, useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  ArrowUpRight,
  BadgeCheck,
  BookOpenText,
  Check,
  ClipboardCopy,
  Code2,
  Download,
  ExternalLink,
  Eye,
  FileCode2,
  Loader2,
  Package,
  PackageCheck,
  RefreshCw,
  Search,
  ShieldAlert,
  X,
} from 'lucide-react'
import { Modal } from '../../components/Modal'
import { MemoryMarkdown } from '../../components/MemoryMarkdown'
import { useSkillFields } from '../../store/skillStore'
import type { MarketplaceCatalog, MarketplaceSkill, MarketplaceSkillPreview, MarketplaceSkillRef } from '../../types/skill'
import { SOURCES } from '../skills/sources'
import { CardColumns } from './CardColumns'
import { Pager, PAGE_SIZE } from './Pager'
import { plazaApi } from './api'
import {
  plazaCardClass,
  plazaCardInteractiveClass,
  plazaEmptyClass,
  plazaFilterChipClass,
  plazaGhostBtnClass,
  plazaInputClass,
  plazaNoticeErrorClass,
  plazaNoticeSuccessClass,
  plazaNoticeWarningClass,
  plazaPrimarySmBtnClass,
  plazaSecondarySmBtnClass,
  plazaSegmentedItemClass,
  plazaSegmentedTrackClass,
} from './styles'

type SourceFilter = 'all' | MarketplaceSkill['source']

function OfficialSkeletonGrid() {
  return (
    <div className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3" aria-busy="true">
      {Array.from({ length: 6 }, (_, index) => (
        <div key={index} className={`${plazaCardClass} animate-pulse p-4`}>
          <div className="flex items-center gap-2">
            <div className="h-5 w-16 rounded-full bg-[var(--app-layer)]" />
            <div className="h-5 w-14 rounded-full bg-[var(--app-layer)]" />
          </div>
          <div className="mt-3 h-4 w-2/3 rounded bg-[var(--app-layer)]" />
          <div className="mt-2.5 space-y-2">
            <div className="h-3 w-full rounded bg-[var(--app-layer)]" />
            <div className="h-3 w-4/5 rounded bg-[var(--app-layer)]" />
          </div>
          <div className="mt-4 flex items-center justify-between border-t border-[var(--app-stroke)] pt-3">
            <div className="h-3.5 w-20 rounded bg-[var(--app-layer)]" />
            <div className="h-3.5 w-14 rounded bg-[var(--app-layer)]" />
          </div>
        </div>
      ))}
    </div>
  )
}

/**
 * 官方技能：OpenAI 的现行来源是 `openai/plugins`（按插件成组），Anthropic 是 `anthropics/skills`（每个技能一张卡）。
 * 卡片流浏览；点开后看 SKILL.md 并安装或批量部署。
 */
export const PlazaOfficialSkills = memo(function PlazaOfficialSkills({ onPageChange }: {
  onPageChange?: () => void
}) {
  const { t, i18n } = useTranslation()
  const { skills, loadSkills, publishSkill } = useSkillFields('skills', 'loadSkills', 'publishSkill')
  const [catalog, setCatalog] = useState<MarketplaceCatalog | null>(null)
  const [warnings, setWarnings] = useState<string[]>([])
  const [query, setQuery] = useState('')
  const [source, setSource] = useState<SourceFilter>('all')
  const [onlyInstalled, setOnlyInstalled] = useState(false)
  const [selected, setSelected] = useState<MarketplaceSkill | null>(null)
  const [preview, setPreview] = useState<MarketplaceSkillPreview | null>(null)
  const [previewMode, setPreviewMode] = useState<'rendered' | 'raw'>('rendered')
  const [copiedId, setCopiedId] = useState<string | null>(null)
  const [pluginContents, setPluginContents] = useState<Record<string, string>>({})
  const [expandedSkill, setExpandedSkill] = useState<string | null>(null)
  const [knownInstalled, setKnownInstalled] = useState<Record<string, boolean>>({})
  const [installing, setInstalling] = useState<string | null>(null)
  const [bulkProgress, setBulkProgress] = useState<{ done: number; total: number } | null>(null)
  const [bulkResult, setBulkResult] = useState<string | null>(null)
  const [loading, setLoading] = useState(true)
  const [previewing, setPreviewing] = useState(false)
  const [page, setPage] = useState(1)
  /** 「安装并部署」的目标 Agent；空表示只安装。 */
  const [deployAgents, setDeployAgents] = useState<string[]>([])
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)

  /** 共享库里已有的官方技能，按来源分组。目录名与写入名不一致时，以预览返回的 installed 为准。 */
  const installedBySource = useMemo(() => {
    const map: Record<string, Set<string>> = {}
    for (const skill of skills) {
      if (!skill.source.startsWith('market-')) continue
      const key = skill.source.slice('market-'.length)
      if (!map[key]) map[key] = new Set()
      map[key].add(skill.name)
    }
    return map
  }, [skills])

  const isSkillInstalled = useCallback((item: MarketplaceSkill, ref: MarketplaceSkillRef) => (
    knownInstalled[ref.id] ?? installedBySource[item.source]?.has(ref.name) ?? false
  ), [knownInstalled, installedBySource])

  const itemInstalledCount = useCallback((item: MarketplaceSkill) => (
    item.skills.reduce((count, ref) => count + (isSkillInstalled(item, ref) ? 1 : 0), 0)
  ), [isSkillInstalled])

  const visibleItems = useMemo(() => {
    const normalized = query.trim().toLowerCase()
    return (catalog?.items ?? []).filter((item) => (
      (source === 'all' || item.source === source)
      && (!onlyInstalled || itemInstalledCount(item) > 0)
      && (!normalized || `${item.name} ${item.description} ${item.category ?? ''}`.toLowerCase().includes(normalized))
    ))
  }, [catalog, query, source, onlyInstalled, itemInstalledCount])

  /** 统计口径分开：卡片数、插件数、插件内部技能数、独立技能数。 */
  const counts = useMemo(() => {
    const items = catalog?.items ?? []
    const plugins = items.filter((item) => item.kind === 'plugin')
    return {
      cards: items.length,
      plugins: plugins.length,
      bundled: plugins.reduce((total, item) => total + item.skills.length, 0),
      standalone: items.length - plugins.length,
    }
  }, [catalog])

  // 换筛选条件后回到第一页。
  useEffect(() => { setPage(1) }, [query, source, onlyInstalled])

  useEffect(() => {
    if (!copiedId) return
    const timer = setTimeout(() => setCopiedId(null), 2500)
    return () => clearTimeout(timer)
  }, [copiedId])

  const pageCount = Math.max(1, Math.ceil(visibleItems.length / PAGE_SIZE))
  const currentPage = Math.min(page, pageCount)
  const pageItems = visibleItems.slice((currentPage - 1) * PAGE_SIZE, currentPage * PAGE_SIZE)

  const loadCatalog = useCallback(async (refresh = false) => {
    setLoading(true)
    setError(null)
    try {
      const next = await plazaApi.marketplaceList(refresh)
      setCatalog(next)
      setWarnings(next.warnings)
    } catch (cause) {
      setError(String(cause))
    } finally {
      setLoading(false)
    }
  }, [])

  const rememberInstalled = useCallback((skillId: string, installed: boolean) => {
    setKnownInstalled((current) => ({ ...current, [skillId]: installed }))
  }, [])

  /** 读取一个技能的 SKILL.md；单技能卡片用它填详情，插件里的技能按需展开。 */
  const loadSkillContent = useCallback(async (item: MarketplaceSkill, ref: MarketplaceSkillRef) => {
    setPluginContents((current) => ({ ...current, [ref.id]: '' }))
    try {
      const result = await plazaApi.marketplacePreview(item.source, ref.id)
      rememberInstalled(ref.id, result.installed)
      return result
    } catch (cause) {
      setPluginContents((current) => {
        const next = { ...current }
        delete next[ref.id]
        return next
      })
      throw new Error(t('marketplace.previewFailed', { error: String(cause) }), { cause })
    }
  }, [rememberInstalled, t])

  const openDetail = useCallback(async (item: MarketplaceSkill) => {
    setSelected(item)
    setPreview(null)
    setPreviewMode('rendered')
    setPluginContents({})
    setExpandedSkill(null)
    setBulkResult(null)
    setError(null)
    if (item.kind !== 'skill' || !item.skills[0]) return
    setPreviewing(true)
    try {
      const result = await loadSkillContent(item, item.skills[0])
      setPreview(result)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setPreviewing(false)
    }
  }, [loadSkillContent])

  async function togglePluginSkill(item: MarketplaceSkill, ref: MarketplaceSkillRef) {
    setError(null)
    if (expandedSkill === ref.id) {
      setExpandedSkill(null)
      return
    }
    setExpandedSkill(ref.id)
    if (pluginContents[ref.id] !== undefined) return
    try {
      const result = await loadSkillContent(item, ref)
      setPluginContents((current) => ({ ...current, [ref.id]: result.content }))
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
    }
  }

  async function copyContent(id: string, content: string) {
    try {
      await navigator.clipboard.writeText(content)
      setCopiedId(id)
    } catch (cause) {
      setError(t('plaza.copyFailed', { error: String(cause) }))
    }
  }

  /** 安装一个技能。批量安装时先不刷新共享库列表，整批结束再刷新一次。 */
  async function installOne(item: MarketplaceSkill, ref: MarketplaceSkillRef, refresh = true) {
    setInstalling(ref.id)
    setError(null)
    try {
      const installed = await plazaApi.marketplaceInstall(item.source, ref.id)
      rememberInstalled(ref.id, true)
      if (refresh) {
        await loadSkills(true)
        setNotice(t('marketplace.installed', { name: installed.name }))
      }
      return installed
    } finally {
      setInstalling(null)
    }
  }

  async function installSelected(item: MarketplaceSkill, ref: MarketplaceSkillRef) {
    try {
      await installOne(item, ref)
    } catch (cause) {
      setError(t('marketplace.installFailed', { error: String(cause) }))
    }
  }

  async function installAll(item: MarketplaceSkill, agents: string[] = []) {
    const refs = item.skills
    setBulkProgress({ done: 0, total: refs.length })
    setBulkResult(null)
    setError(null)
    const failures: string[] = []
    let done = 0
    for (const ref of refs) {
      try {
        const installed = await installOne(item, ref, false)
        if (agents.length > 0) {
          const targets = Array.from(new Set([...installed.assigned_agents, ...agents]))
          const { deployments } = await publishSkill(installed.source, installed.name, targets)
          const errors = deployments.flatMap((result) => result.state === 'failed' ? [`${result.target}: ${result.error}`] : [])
          if (errors.length) failures.push(`${ref.name}：${errors.join('；')}`)
        }
      } catch (cause) {
        failures.push(`${ref.name}：${String(cause)}`)
      }
      done += 1
      setBulkProgress({ done, total: refs.length })
    }
    await loadSkills(true)
    setBulkProgress(null)
    const agentLabels = agents.map((id) => SOURCES.find((entry) => entry.id === id)?.label ?? id).join('、')
    setBulkResult(failures.length === 0
      ? agents.length > 0
        ? t('marketplace.deployAllDone', { name: item.name, count: refs.length, agents: agentLabels })
        : t('marketplace.installAllDone', { name: item.name, count: refs.length })
      : t('marketplace.installAllPartial', { name: item.name, done: refs.length - failures.length, total: refs.length, errors: failures.join('；') }))
    setNotice(null)
  }

  useEffect(() => {
    void loadSkills()
    void loadCatalog()
    // 目录只在进入时读取一次；刷新是用户的显式操作。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  useEffect(() => {
    if (!notice) return
    const timer = setTimeout(() => setNotice(null), 5000)
    return () => clearTimeout(timer)
  }, [notice])

  const closeDetail = () => {
    setSelected(null)
    setExpandedSkill(null)
    setBulkResult(null)
    setDeployAgents([])
    setError(null)
  }

  const fetchedAt = catalog?.fetched_at
    ? new Intl.DateTimeFormat(i18n.language, { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(catalog.fetched_at))
    : null
  const selectedRef = selected?.kind === 'skill' ? selected.skills[0] : null
  const selectedInstalled = selected && selectedRef ? isSkillInstalled(selected, selectedRef) : false
  const selectedPluginInstalledCount = selected && !selectedRef ? itemInstalledCount(selected) : 0
  const hasFilters = Boolean(query.trim() || source !== 'all' || onlyInstalled)

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="min-w-0 flex-1 text-xs leading-5 text-[var(--app-secondary)]">{t('marketplace.subtitle')}</p>
        <div className="flex flex-wrap items-center gap-3 text-xs text-[var(--app-secondary)]">
          {catalog && <span className="tabular-nums">{t('marketplace.summary', counts)}</span>}
          {fetchedAt && <span>{catalog?.from_cache ? t('marketplace.cached') : t('marketplace.updatedAt', { time: fetchedAt })}</span>}
          <button type="button" onClick={() => { void loadCatalog(true) }} disabled={loading} className={plazaSecondarySmBtnClass}>
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} />
            <span>{t('marketplace.refresh')}</span>
          </button>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-2.5">
        <div className="relative min-w-[15rem] flex-1">
          <Search className="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-[var(--app-secondary)]" aria-hidden="true" />
          <input
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t('marketplace.search')}
            aria-label={t('marketplace.search')}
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

        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label={t('marketplace.sourceFilter')}>
          {(['all', 'openai', 'anthropic'] as const).map((id) => (
            <button
              type="button"
              key={id}
              aria-pressed={source === id}
              onClick={() => setSource(id)}
              className={plazaFilterChipClass(source === id)}
            >
              {id === 'all' ? t('skills.all') : id === 'openai' ? 'OpenAI' : 'Anthropic'}
            </button>
          ))}
          <button
            type="button"
            aria-pressed={onlyInstalled}
            onClick={() => setOnlyInstalled((value) => !value)}
            className={plazaFilterChipClass(onlyInstalled)}
          >
            <Check className="h-3 w-3" aria-hidden="true" />
            <span>{t('plaza.onlyInstalled')}</span>
          </button>
        </div>
      </div>

      {warnings.length > 0 && (
        <div role="status" className={`${plazaNoticeWarningClass} !flex-col !gap-1.5`}>
          <p className="font-medium">{t('marketplace.warningsTitle')}</p>
          <ul className="list-disc space-y-0.5 pl-5 text-xs">
            {warnings.map((warning) => <li key={warning}>{warning}</li>)}
          </ul>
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
      {error && !selected && (
        <div role="alert" className={plazaNoticeErrorClass}>
          <span className="break-all">{error}</span>
          <button type="button" onClick={() => { void loadCatalog(true) }} className="shrink-0 text-xs font-medium underline underline-offset-2">
            {t('common.reload')}
          </button>
        </div>
      )}

      {loading && !catalog ? (
        <OfficialSkeletonGrid />
      ) : visibleItems.length === 0 ? (
        <div className={plazaEmptyClass}>
          <Package className="h-8 w-8 text-[var(--app-secondary)]/60" aria-hidden="true" />
          <p className="text-sm text-[var(--app-secondary)]">{t('marketplace.empty')}</p>
          {hasFilters && (
            <button
              type="button"
              onClick={() => { setQuery(''); setSource('all'); setOnlyInstalled(false) }}
              className={plazaSecondarySmBtnClass}
            >
              {t('plaza.clearFilter')}
            </button>
          )}
        </div>
      ) : (
        <>
          <CardColumns
            items={pageItems}
            getKey={(item) => item.id}
            minWidth={285}
            maxColumns={4}
            estimate={(item) => 165 + Math.min(item.description.length, 320) / 4}
            renderItem={(item) => {
              const only = item.kind === 'skill' ? item.skills[0] : null
              const installedCount = itemInstalledCount(item)
              return (
                <article className={`${plazaCardInteractiveClass} group flex flex-col p-4`}>
                  <button
                    type="button"
                    onClick={() => { void openDetail(item) }}
                    className="rounded-md text-left focus-visible:outline-2 focus-visible:outline-[var(--app-focus)]"
                  >
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="inline-flex items-center gap-1 rounded-full bg-[var(--app-accent-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--app-accent)]">
                        <BadgeCheck className="h-3 w-3" aria-hidden="true" />
                        {item.source_label}
                      </span>
                      {item.category && (
                        <span className="rounded-full border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2 py-0.5 text-[11px] font-medium text-[var(--app-secondary)]">
                          {item.category}
                        </span>
                      )}
                      {only && installedCount > 0 && (
                        <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/12 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                          <Check className="h-3 w-3" aria-hidden="true" />
                          {t('marketplace.installedBadge')}
                        </span>
                      )}
                      {!only && installedCount > 0 && (
                        <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/12 px-2 py-0.5 text-[11px] font-medium tabular-nums text-emerald-700 dark:text-emerald-300">
                          <Check className="h-3 w-3" aria-hidden="true" />
                          {t('plaza.pluginProgress', { installed: installedCount, total: item.skills.length })}
                        </span>
                      )}
                    </div>
                    <h3 className="mt-2.5 break-words text-[15px] font-semibold leading-snug text-[var(--app-text)] transition-colors group-hover:text-[var(--app-accent)]">
                      {item.name}
                    </h3>
                    <p className="mt-2 line-clamp-4 text-[13px] leading-relaxed text-[var(--app-secondary)]">
                      {item.description || t('skills.noDescription')}
                    </p>
                  </button>

                  <div className="mt-3.5 flex items-center justify-between gap-2 border-t border-[var(--app-stroke)] pt-2.5">
                    <span className="inline-flex items-center gap-1.5 text-xs tabular-nums text-[var(--app-secondary)]">
                      {item.kind === 'plugin'
                        ? <><Package className="h-3.5 w-3.5" aria-hidden="true" />{t('marketplace.pluginSkills', { count: item.skills.length })}</>
                        : <><FileCode2 className="h-3.5 w-3.5" aria-hidden="true" />{t('marketplace.fileCount', { count: only?.file_count ?? 0 })}</>}
                    </span>
                    <button
                      type="button"
                      onClick={() => { void openDetail(item) }}
                      className="inline-flex items-center gap-0.5 text-xs font-medium text-[var(--app-accent)] hover:underline"
                    >
                      <span>{t('plaza.viewDetail')}</span>
                      <ArrowUpRight className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  </div>
                </article>
              )
            }}
          />
          <Pager
            page={currentPage}
            pageCount={pageCount}
            onChange={(next) => {
              setPage(next)
              onPageChange?.()
            }}
          />
        </>
      )}

      {selected && (
        <Modal labelledBy="plaza-official-skill-title" busy={!!bulkProgress} dismissOnBackdrop={!bulkProgress} onClose={closeDetail}>
          <div className="flex max-h-[86vh] w-full max-w-[min(60rem,94vw)] flex-col overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] shadow-xl">
            <header className="border-b border-[var(--app-stroke)] px-5 py-4">
              <div className="flex items-start justify-between gap-4">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <h2 id="plaza-official-skill-title" className="break-words text-base font-semibold text-[var(--app-text)]">
                      {selected.name}
                    </h2>
                    <span className="inline-flex items-center gap-1 rounded-full bg-[var(--app-accent-soft)] px-2 py-0.5 text-xs font-medium text-[var(--app-accent)]">
                      <BadgeCheck className="h-3.5 w-3.5" aria-hidden="true" />
                      {selected.source_label}
                    </span>
                    {selected.category && (
                      <span className="rounded-full border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2 py-0.5 text-xs font-medium text-[var(--app-secondary)]">
                        {selected.category}
                      </span>
                    )}
                    {selectedRef && selectedInstalled && (
                      <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/12 px-2 py-0.5 text-xs font-medium text-emerald-700 dark:text-emerald-300">
                        <PackageCheck className="h-3.5 w-3.5" aria-hidden="true" />
                        {t('marketplace.installedBadge')}
                      </span>
                    )}
                    {!selectedRef && selectedPluginInstalledCount > 0 && (
                      <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/12 px-2 py-0.5 text-xs font-medium tabular-nums text-emerald-700 dark:text-emerald-300">
                        <PackageCheck className="h-3.5 w-3.5" aria-hidden="true" />
                        {t('plaza.pluginProgress', { installed: selectedPluginInstalledCount, total: selected.skills.length })}
                      </span>
                    )}
                  </div>
                  <p className="mt-1.5 text-sm leading-6 text-[var(--app-secondary)]">
                    {selected.description || t('skills.noDescription')}
                  </p>
                  <a
                    href={selected.skill_url}
                    target="_blank"
                    rel="noreferrer"
                    className="mt-1.5 inline-flex items-center gap-1 text-xs font-medium text-[var(--app-accent)] hover:underline"
                  >
                    <span>{t('marketplace.viewSource')}</span>
                    <ExternalLink className="h-3 w-3" aria-hidden="true" />
                  </a>
                </div>

                <div className="flex shrink-0 items-start gap-2">
                  {selectedRef ? (
                    <button
                      type="button"
                      onClick={() => { void installSelected(selected, selectedRef) }}
                      disabled={!preview || previewing || installing === selectedRef.id}
                      className={plazaPrimarySmBtnClass}
                      data-autofocus
                    >
                      {installing === selectedRef.id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Download className="h-3.5 w-3.5" />}
                      <span>{t(selectedInstalled ? 'marketplace.updateInstall' : 'marketplace.install')}</span>
                    </button>
                  ) : (
                    <div className="flex flex-col items-end gap-1">
                      <div className="flex flex-wrap items-center justify-end gap-2">
                        <button
                          type="button"
                          onClick={() => { void installAll(selected) }}
                          disabled={!!bulkProgress || selected.skills.length === 0}
                          className={plazaSecondarySmBtnClass}
                        >
                          {t('marketplace.installAll', { count: selected.skills.length })}
                        </button>
                        <button
                          type="button"
                          onClick={() => { void installAll(selected, deployAgents) }}
                          disabled={!!bulkProgress || selected.skills.length === 0 || deployAgents.length === 0}
                          className={plazaPrimarySmBtnClass}
                        >
                          {bulkProgress ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Download className="h-3.5 w-3.5" />}
                          <span>{t('marketplace.installAndDeploy', { count: selected.skills.length })}</span>
                        </button>
                      </div>
                      {bulkProgress && (
                        <p role="status" className="text-xs tabular-nums text-[var(--app-secondary)]">
                          {t('marketplace.installingAll', { done: bulkProgress.done, total: bulkProgress.total })}
                        </p>
                      )}
                    </div>
                  )}

                  <button
                    type="button"
                    onClick={closeDetail}
                    disabled={!!bulkProgress}
                    aria-label={t('plaza.closeDialog')}
                    className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] disabled:opacity-40"
                  >
                    <X className="h-4 w-4" />
                  </button>
                </div>
              </div>

              {error && (
                <div role="alert" className={`${plazaNoticeErrorClass} mt-3`}>
                  <span className="break-all text-xs">{error}</span>
                </div>
              )}
              {bulkResult && (
                <div role="status" className={`${plazaNoticeSuccessClass} mt-3`}>
                  <span className="break-all text-xs">{bulkResult}</span>
                </div>
              )}
            </header>

            <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4">
              <div className={plazaNoticeWarningClass}>
                <div className="flex gap-2.5">
                  <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
                  <p className="text-xs leading-5">{t('marketplace.securityNotice')}</p>
                </div>
              </div>

              {selectedRef ? (
                <>
                  <section>
                    <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <h3 className="text-sm font-semibold text-[var(--app-text)]">SKILL.md</h3>
                        {previewing && <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--app-secondary)]" aria-hidden="true" />}
                      </div>
                      <div className="flex items-center gap-2">
                        <div role="group" aria-label={t('plaza.bodyMode')} className={plazaSegmentedTrackClass}>
                          <button
                            type="button"
                            aria-pressed={previewMode === 'rendered'}
                            onClick={() => setPreviewMode('rendered')}
                            className={`${plazaSegmentedItemClass(previewMode === 'rendered')} !px-2 !py-1`}
                          >
                            <Eye className="h-3 w-3" aria-hidden="true" />
                            <span>{t('plaza.contentTabRendered')}</span>
                          </button>
                          <button
                            type="button"
                            aria-pressed={previewMode === 'raw'}
                            onClick={() => setPreviewMode('raw')}
                            className={`${plazaSegmentedItemClass(previewMode === 'raw')} !px-2 !py-1`}
                          >
                            <Code2 className="h-3 w-3" aria-hidden="true" />
                            <span>{t('plaza.contentTabRaw')}</span>
                          </button>
                        </div>
                        {preview?.content && (
                          <button
                            type="button"
                            onClick={() => { void copyContent('main', preview.content) }}
                            className={plazaGhostBtnClass}
                          >
                            {copiedId === 'main'
                              ? <Check className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" />
                              : <ClipboardCopy className="h-3.5 w-3.5" />}
                            <span>{t(copiedId === 'main' ? 'plaza.copied' : 'plaza.copySkillMd')}</span>
                          </button>
                        )}
                      </div>
                    </div>

                    {preview?.content ? (
                      previewMode === 'rendered' ? (
                        <div className="max-h-[28rem] overflow-y-auto rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-4 py-3.5">
                          <MemoryMarkdown content={preview.content} />
                        </div>
                      ) : (
                        <pre className="max-h-[28rem] overflow-auto whitespace-pre-wrap rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-4 font-mono text-xs leading-6 text-[var(--app-text)]">
                          {preview.content}
                        </pre>
                      )
                    ) : (
                      <div className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-4 text-xs text-[var(--app-secondary)]">
                        {t('marketplace.loadingPreview')}
                      </div>
                    )}
                  </section>

                  {preview && preview.files.length > 0 && (
                    <section>
                      <h3 className="mb-2 flex items-center gap-2 text-xs font-semibold text-[var(--app-text)]">
                        <BookOpenText className="h-3.5 w-3.5" aria-hidden="true" />
                        <span>{t('marketplace.packageFiles', { count: preview.files.length })}</span>
                      </h3>
                      <div className="flex flex-wrap gap-1.5">
                        {preview.files.map((file) => (
                          <span key={file} className="rounded border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2 py-0.5 font-mono text-[11px] text-[var(--app-secondary)]">
                            {file}
                          </span>
                        ))}
                      </div>
                    </section>
                  )}
                </>
              ) : (
                <section className="space-y-3.5">
                  <div className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-4 py-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <p className="text-xs font-semibold text-[var(--app-text)]">{t('marketplace.deployTo')}</p>
                      <div className="flex items-center gap-2 text-xs">
                        <button
                          type="button"
                          onClick={() => setDeployAgents(SOURCES.map((agent) => agent.id))}
                          className="font-medium text-[var(--app-accent)] hover:underline"
                        >
                          {t('plaza.selectAllAgents')}
                        </button>
                        {deployAgents.length > 0 && (
                          <button
                            type="button"
                            onClick={() => setDeployAgents([])}
                            className="text-[var(--app-secondary)] hover:text-[var(--app-text)] hover:underline"
                          >
                            {t('plaza.clearAllAgents')}
                          </button>
                        )}
                      </div>
                    </div>
                    <div className="mt-2.5 flex flex-wrap gap-1.5">
                      {SOURCES.map((agent) => {
                        const active = deployAgents.includes(agent.id)
                        return (
                          <button
                            key={agent.id}
                            type="button"
                            aria-pressed={active}
                            onClick={() => setDeployAgents((current) => active ? current.filter((id) => id !== agent.id) : [...current, agent.id])}
                            className={plazaFilterChipClass(active)}
                          >
                            {agent.label}
                          </button>
                        )
                      })}
                    </div>
                    <p className="mt-2 text-xs leading-5 text-[var(--app-secondary)]">{t('marketplace.deployHint')}</p>
                  </div>

                  <p className="text-xs leading-5 text-[var(--app-secondary)]">{t('marketplace.pluginMcpNotice')}</p>

                  <ul className="divide-y divide-[var(--app-stroke)] overflow-hidden rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)]">
                    {selected.skills.map((ref) => {
                      const installed = isSkillInstalled(selected, ref)
                      const expanded = expandedSkill === ref.id
                      const content = pluginContents[ref.id]
                      return (
                        <li key={ref.id} className="transition-colors hover:bg-[var(--app-hover)]/50">
                          <div className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5">
                            <div className="min-w-0">
                              <p className="flex flex-wrap items-center gap-2 break-words text-sm font-medium text-[var(--app-text)]">
                                <span>{ref.name}</span>
                                {installed && (
                                  <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                                    {t('marketplace.installedBadge')}
                                  </span>
                                )}
                              </p>
                              <p className="mt-0.5 text-xs tabular-nums text-[var(--app-secondary)]">
                                {t('marketplace.fileCount', { count: ref.file_count })}
                              </p>
                            </div>
                            <div className="flex items-center gap-1.5">
                              <button
                                type="button"
                                aria-expanded={expanded}
                                onClick={() => { void togglePluginSkill(selected, ref) }}
                                className={plazaSecondarySmBtnClass}
                              >
                                {t(expanded ? 'marketplace.hideSkill' : 'marketplace.viewSkill')}
                              </button>
                              <button
                                type="button"
                                onClick={() => { void installSelected(selected, ref) }}
                                disabled={!!bulkProgress || installing === ref.id}
                                className={plazaSecondarySmBtnClass}
                              >
                                {installing === ref.id && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                                <span>{t(installed ? 'marketplace.reinstallSkill' : 'marketplace.installSkill')}</span>
                              </button>
                            </div>
                          </div>
                          {expanded && (
                            <div className="border-t border-[var(--app-stroke)] bg-[var(--app-layer)] px-3.5 py-3">
                              {content ? (
                                <>
                                  <div className="mb-2 flex justify-end">
                                    <button
                                      type="button"
                                      onClick={() => { void copyContent(ref.id, content) }}
                                      className={plazaGhostBtnClass}
                                    >
                                      {copiedId === ref.id
                                        ? <Check className="h-3 w-3 text-emerald-600 dark:text-emerald-400" />
                                        : <ClipboardCopy className="h-3 w-3" />}
                                      <span>{t(copiedId === ref.id ? 'plaza.copied' : 'plaza.copySkillMd')}</span>
                                    </button>
                                  </div>
                                  <div className="max-h-72 overflow-y-auto">
                                    <MemoryMarkdown content={content} />
                                  </div>
                                </>
                              ) : (
                                <p className="flex items-center gap-2 text-xs text-[var(--app-secondary)]">
                                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                  <span>{t('marketplace.loadingPreview')}</span>
                                </p>
                              )}
                            </div>
                          )}
                        </li>
                      )
                    })}
                  </ul>
                </section>
              )}
            </div>
          </div>
        </Modal>
      )}
    </div>
  )
})
