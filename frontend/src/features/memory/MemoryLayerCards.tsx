import { memo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Brain, ChevronDown, ChevronUp, FileText, Loader2, Pencil, Plus, RefreshCw, Trash2 } from 'lucide-react'
import { useMemoryFields, type MemoryLoadStatus } from '../../store/memoryStore'
import { ErrorRecovery } from '../../components/ErrorRecovery'
import { MemoryMarkdown } from '../../components/MemoryMarkdown'
import { UserMemoryList } from '../../components/UserMemoryList'
import { Modal } from '../../components/Modal'
import { normalizeL2Document } from '../../lib/thinking'
import { formatLocalDateTime as localTime } from '../../lib/dateTime'
import type { MemoryItem, MemoryLayerDocument } from '../../types/memory'

// L2 正文与 L3 文档列表使用同一套内部滚动，标题和顶部操作不参与滚动。
const MEMORY_CONTENT_SCROLL_CLASS = 'max-h-80 min-w-0 max-w-full overflow-y-auto overscroll-contain pr-1'

function looksLikeModelAnalysis(content: string) {
  const opening = content.trim().slice(0, 180).toLowerCase()
  return /^(the user wants|let me (analyze|review|think)|i (need|will|should) |analysis:)/.test(opening)
}

function isInvalidL3Draft(content: string) {
  const normalized = content.trim().toLowerCase()
  return looksLikeModelAnalysis(content)
    || normalized.includes('pending human approval')
    || normalized.includes('[内容已截断]')
    || normalized.includes('[truncated]')
}

function errorMessage(error: unknown) {
  if (error instanceof Error && error.message.trim()) return error.message.trim()
  if (typeof error === 'string' && error.trim()) return error.trim()
  if (error && typeof error === 'object') {
    for (const key of ['message', 'error', 'detail'] as const) {
      const value = (error as Record<string, unknown>)[key]
      if (typeof value === 'string' && value.trim()) return value.trim()
    }
    try {
      return JSON.stringify(error)
    } catch {
      // Fall through to the generic representation below.
    }
  }
  return String(error)
}

function InlineActionError({ text }: { text: string }) {
  return (
    <div role="alert" aria-live="assertive" className="mt-2 whitespace-pre-wrap break-words rounded-md border border-red-200 bg-red-50 px-2.5 py-2 text-xs leading-5 text-red-800 dark:border-red-900/70 dark:bg-red-950/30 dark:text-red-200">
      {text}
      <ErrorRecovery error={text} />
    </div>
  )
}

function InlineActionSuccess({ text }: { text: string }) {
  return (
    <div role="status" aria-live="polite" className="mt-2 whitespace-pre-wrap break-words rounded-md border border-green-200 bg-green-50 px-2.5 py-2 text-xs leading-5 text-green-800 dark:border-green-900/70 dark:bg-green-950/30 dark:text-green-200">
      {text}
    </div>
  )
}

export function MemorySectionStatus({ status, loadingLabel, onRetry }: { status: MemoryLoadStatus; loadingLabel?: string; onRetry: () => void }) {
  const { t } = useTranslation()
  if (status === 'ready') return null
  return <p role="status" aria-live="polite" className="inline-flex items-center gap-1.5 text-xs text-gray-500 dark:text-gray-400">
    {status === 'error' ? <>{t('memory.sectionLoadFailed')}<button type="button" onClick={onRetry} className="font-medium text-violet-600 hover:underline dark:text-violet-300">{t('common.retry')}</button></> : <><Loader2 size={13} className="animate-spin motion-reduce:animate-none" />{loadingLabel ?? t('memory.overviewLoading')}</>}
  </p>
}

function LayerWindow({ document }: { document: MemoryLayerDocument }) {
  const { t } = useTranslation()
  if (!document.window_start || !document.window_end) return null
  return <span className="text-gray-500">{t('memory.layerWindowRange', { start: localTime(document.window_start), end: localTime(document.window_end) })}</span>
}

export const MemoryLayerCards = memo(function MemoryLayerCards({
  customMemories,
  customStatus,
  onRetryCustom,
  onFlash,
}: {
  customMemories: MemoryItem[]
  customStatus: MemoryLoadStatus
  onRetryCustom: () => void
  onFlash: (kind: 'ok' | 'err', text: string) => void
}) {
  const { t } = useTranslation()
  const {
    l2Documents,
    l3Documents,
    memoryLoadState,
    loadMemoryLayers,
    consolidateShortTermMemory,
    draftLongTermProfile,
    publishLongTermProfile,
    updatePublishedMemoryDocument,
    deleteLongTermProfileDraft,
    addUserMemory,
  } = useMemoryFields(
    'l2Documents',
    'l3Documents',
    'memoryLoadState',
    'loadMemoryLayers',
    'consolidateShortTermMemory',
    'draftLongTermProfile',
    'publishLongTermProfile',
    'updatePublishedMemoryDocument',
    'deleteLongTermProfileDraft',
    'addUserMemory',
  )

  const [consolidatingL2, setConsolidatingL2] = useState(false)
  const [l2ConsolidationError, setL2ConsolidationError] = useState<string | null>(null)
  const [l2ConsolidationSuccess, setL2ConsolidationSuccess] = useState<string | null>(null)
  const [draftingL3, setDraftingL3] = useState(false)
  const [l3DraftError, setL3DraftError] = useState<string | null>(null)
  const [publishingL3, setPublishingL3] = useState<string | null>(null)
  const [deletingL3, setDeletingL3] = useState<string | null>(null)
  const [l3DeleteTarget, setL3DeleteTarget] = useState<MemoryLayerDocument | null>(null)
  // 用户自定义添加：折叠表单，提交后写入 user_defined 长期记忆。
  const [userMemoryOpen, setUserMemoryOpen] = useState(false)
  const [userMemoryContent, setUserMemoryContent] = useState('')
  const [userMemoryType, setUserMemoryType] = useState('fact')
  const [addingUserMemory, setAddingUserMemory] = useState(false)
  const [userMemoryErrors, setUserMemoryErrors] = useState<Partial<Record<'l2' | 'l3', string>>>({})
  const [userMemorySuccesses, setUserMemorySuccesses] = useState<Partial<Record<'l2' | 'l3', string>>>({})
  // 草案编辑：只存在组件状态里，不单独持久化；发布时随发布落盘，
  // 离开页面即丢弃。
  const [editingL3Id, setEditingL3Id] = useState<string | null>(null)
  const [editingL3Content, setEditingL3Content] = useState('')
  // L2 工作记忆编辑：L2 生成即发布，保存即覆盖当前发布版。
  const [editingL2, setEditingL2] = useState(false)
  const [editingL2Content, setEditingL2Content] = useState('')
  const [savingL2, setSavingL2] = useState(false)
  // L2 卡片的自定义添加展开态（与 L3 卡片共用同一份表单内容与提交状态）。
  const [l2UserMemoryOpen, setL2UserMemoryOpen] = useState(false)

  const visibleL3Documents = l3Documents.filter((document) => !isInvalidL3Draft(document.content))
  const invalidL3Drafts = l3Documents.filter((document) => document.state === 'draft' && isInvalidL3Draft(document.content))

  async function handleL2Consolidation() {
    if (consolidatingL2) return
    setL2ConsolidationError(null)
    setL2ConsolidationSuccess(null)
    setConsolidatingL2(true)
    try {
      const result = await consolidateShortTermMemory()
      setL2ConsolidationSuccess(result.message)
      onFlash('ok', t('memory.l2ConsolidationSucceeded', { message: result.message }))
    } catch (error) {
      const message = errorMessage(error)
      setL2ConsolidationError(message)
      onFlash('err', t('memory.l2ConsolidationFailed', { error: message }))
    } finally { setConsolidatingL2(false) }
  }

  // L2 编辑保存：直接覆盖当前发布版，下一次注入与 L3 草案立刻生效。
  async function handleL2Save(document: MemoryLayerDocument) {
    if (savingL2 || !editingL2Content.trim()) return
    setSavingL2(true)
    try {
      await updatePublishedMemoryDocument(document.id, editingL2Content)
      setEditingL2(false)
      setEditingL2Content('')
      onFlash('ok', t('memory.l2SaveToast'))
    } catch (error) { onFlash('err', `${t('common.failed')}: ${String(error)}`) } finally { setSavingL2(false) }
  }

  // 已发布 L3 Profile 的手动编辑：保存即覆盖当前发布版，立刻用于注入，
  // 并作为下一次「创建草案」的权威基线输入。
  async function handleL3SavePublished(document: MemoryLayerDocument) {
    if (publishingL3 || !editingL3Content.trim()) return
    if (isInvalidL3Draft(editingL3Content)) {
      onFlash('err', t('memory.l3InvalidSave'))
      return
    }
    setPublishingL3(document.id)
    try {
      await updatePublishedMemoryDocument(document.id, editingL3Content)
      setEditingL3Id(null)
      setEditingL3Content('')
      onFlash('ok', t('memory.l3UpdatedToast'))
    } catch (error) { onFlash('err', `${t('common.failed')}: ${String(error)}`) } finally { setPublishingL3(null) }
  }

  async function handleL3Draft() {
    if (draftingL3) return
    setL3DraftError(null)
    setDraftingL3(true)
    try {
      const result = await draftLongTermProfile()
      onFlash('ok', result.message)
    } catch (error) {
      const message = String(error)
      setL3DraftError(message)
      onFlash('err', `${t('common.failed')}: ${message}`)
    } finally { setDraftingL3(false) }
  }

  async function handleL3Publish(document: MemoryLayerDocument) {
    const edited = editingL3Id === document.id ? editingL3Content : null
    const effectiveContent = edited ?? document.content
    if (isInvalidL3Draft(effectiveContent)) {
      onFlash('err', t('memory.l3InvalidPublish'))
      return
    }
    if (publishingL3) return
    setPublishingL3(document.id)
    try {
      // 编辑不单独保存：仅在发布这一刻把编辑后的正文交给后端覆盖发布。
      await publishLongTermProfile(document.id, edited?.trim() || undefined)
      setEditingL3Id(null)
      setEditingL3Content('')
      onFlash('ok', t('memory.l3PublishedToast'))
    } catch (error) { onFlash('err', `${t('common.failed')}: ${String(error)}`) } finally { setPublishingL3(null) }
  }

  async function confirmL3DraftDelete() {
    if (!l3DeleteTarget || deletingL3) return
    const document = l3DeleteTarget
    setDeletingL3(document.id)
    try {
      await deleteLongTermProfileDraft(document.id)
      setL3DeleteTarget(null)
      onFlash('ok', t('memory.l3DraftDeleted'))
    } catch (error) { onFlash('err', `${t('common.failed')}: ${String(error)}`) } finally { setDeletingL3(null) }
  }

  const userMemoryTypeOptions = [
    { value: 'fact', label: t('memory.userDefinedTypeFact') },
    { value: 'decision', label: t('memory.userDefinedTypeDecision') },
    { value: 'constraint', label: t('memory.userDefinedTypeConstraint') },
    { value: 'preference_candidate', label: t('memory.userDefinedTypePreference') },
    { value: 'open_item', label: t('memory.userDefinedTypeOpenItem') },
  ]

  async function handleAddUserMemory(scope: 'l2' | 'l3') {
    const content = userMemoryContent.trim()
    if (!content || addingUserMemory) return
    setUserMemoryErrors((previous) => ({ ...previous, [scope]: undefined }))
    setUserMemorySuccesses((previous) => ({ ...previous, [scope]: undefined }))
    setAddingUserMemory(true)
    try {
      await addUserMemory(content, userMemoryType, scope)
      setUserMemoryContent('')
      if (scope === 'l2') setL2UserMemoryOpen(false)
      else setUserMemoryOpen(false)
      const message = t(scope === 'l2' ? 'memory.workMemoryAdded' : 'memory.longTermMemoryAdded')
      setUserMemorySuccesses((previous) => ({ ...previous, [scope]: message }))
      onFlash('ok', message)
    } catch (e) {
      const message = errorMessage(e)
      setUserMemoryErrors((previous) => ({ ...previous, [scope]: message }))
      onFlash('err', t(scope === 'l2' ? 'memory.workMemoryAddFailed' : 'memory.longTermMemoryAddFailed', { error: message }))
    } finally { setAddingUserMemory(false) }
  }

  return (
    <>
      {/* L2 / L3 层级记忆：明确与 L1 清洗分开，只有已发布 L3 才会注入 Agent。 */}
      <section className="order-30 grid auto-rows-fr items-stretch gap-3 xl:grid-cols-2">
        <article className="min-w-0 max-h-[36rem] overflow-y-auto overscroll-contain rounded-xl border border-sky-200 bg-sky-50/40 p-4 dark:border-sky-900/70 dark:bg-sky-950/20">
          <div className="flex items-start gap-2">
            <div className="mt-0.5 rounded-md bg-sky-500/10 p-1.5 text-sky-600 dark:text-sky-300"><FileText size={14} /></div>
            <div className="min-w-0 flex-1 min-h-[62px]"><h2 className="text-sm font-semibold text-gray-800 dark:text-gray-100">{t('memory.l2Title')}</h2><p className="mt-0.5 text-xs leading-5 text-gray-500 dark:text-gray-400 line-clamp-2" title={t('memory.l2Hint')}>{t('memory.l2Hint')}</p></div>
            <button onClick={() => { void handleL2Consolidation() }} disabled={consolidatingL2} className="inline-flex shrink-0 items-center gap-1.5 rounded-md bg-sky-600 px-2.5 py-1.5 text-xs font-medium text-white hover:bg-sky-500 disabled:opacity-50">{consolidatingL2 ? <Loader2 size={13} className="animate-spin" /> : <RefreshCw size={13} />}{consolidatingL2 ? t('memory.l2Generating') : t('memory.l2Generate')}</button>
          </div>
          {l2ConsolidationError && <InlineActionError text={t('memory.l2ConsolidationFailed', { error: l2ConsolidationError })} />}
          {l2ConsolidationSuccess && <InlineActionSuccess text={t('memory.l2ConsolidationSucceeded', { message: l2ConsolidationSuccess })} />}
          {/* 用户自定义添加：与右侧 L3 卡片同位置（操作按钮底下），共用同一份
              表单内容与提交状态；写入的条目会在 L2 巩固时强制并入证据。 */}
          <div className="mt-3 rounded-md border border-sky-200 bg-white/70 px-3 py-2.5 dark:border-sky-900/70 dark:bg-gray-900/30">
            <button
              type="button"
              onClick={() => setL2UserMemoryOpen((open) => !open)}
              aria-expanded={l2UserMemoryOpen}
              className="inline-flex items-center gap-1.5 text-sm font-medium text-sky-700 dark:text-sky-300"
              title={t('memory.userDefinedPlaceholder')}
            >
              <Plus size={15} />
              {t('memory.userDefinedAdd')}
              {l2UserMemoryOpen ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
            </button>
            {l2UserMemoryOpen && (
              <div className="mt-2 space-y-2">
                <textarea
                  value={userMemoryContent}
                  onChange={(e) => setUserMemoryContent(e.target.value)}
                  placeholder={t('memory.userDefinedPlaceholder')}
                  rows={3}
                  className="w-full rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-700 px-2.5 py-1.5 text-sm text-gray-800 dark:text-gray-100 focus:outline-none focus:ring-1 focus:ring-sky-500"
                />
                <div className="flex items-center gap-2">
                  <select
                    aria-label={t('memory.userDefinedTypeLabel')}
                    value={userMemoryType}
                    onChange={(e) => setUserMemoryType(e.target.value)}
                    className="rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-700 px-2 py-1.5 text-sm text-gray-800 dark:text-gray-100 focus:outline-none"
                  >
                    {userMemoryTypeOptions.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
                  </select>
                  <button
                    type="button"
                    onClick={() => { void handleAddUserMemory('l2') }}
                    disabled={addingUserMemory || !userMemoryContent.trim()}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-sky-600 hover:bg-sky-500 disabled:opacity-50 text-white text-sm font-medium"
                  >
                    {addingUserMemory ? <Loader2 size={15} className="animate-spin" /> : <Plus size={15} />}
                    {t('memory.userDefinedAdd')}
                  </button>
                </div>
              </div>
            )}
          </div>
          {userMemoryErrors.l2 && <InlineActionError text={t('memory.workMemoryAddFailed', { error: userMemoryErrors.l2 })} />}
          {userMemorySuccesses.l2 && <InlineActionSuccess text={userMemorySuccesses.l2} />}
          <MemorySectionStatus status={memoryLoadState.l2} onRetry={() => { void loadMemoryLayers(true).catch(() => {}) }} />
          <UserMemoryList accent="sky" scope="l2" memories={customMemories} />
          {customStatus === 'error' && <MemorySectionStatus status="error" onRetry={onRetryCustom} />}
          {l2Documents.find((document) => document.state === 'published') ? (() => {
            const document = l2Documents.find((item) => item.state === 'published')!
            const content = normalizeL2Document(document.content)
            const repairedLegacyContent = content !== document.content.trim()
            const hasAnalysisPreamble = looksLikeModelAnalysis(content)
            return <div className="mt-3 flex min-h-0 flex-1 flex-col border-t border-sky-200/70 pt-3 dark:border-sky-900/70">
              {/* 已发布区块与右侧 L3 文档行同构：同一套底纹卡片 +
                  绿色状态标签 + 灰色元信息行，两卡格式统一。
                  content-visibility：滚出视口时跳过子树布局与绘制，
                  降低滚动成本。 */}
              <div className="min-w-0 flex-1 rounded-md bg-white/70 px-2.5 py-2 dark:bg-gray-900/30 [content-visibility:auto] [contain-intrinsic-size:auto_320px]">
                <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs">
                  <span className="text-green-600 dark:text-green-300">{t('memory.l2Published')}</span>
                  <span className="min-w-0 text-gray-500 dark:text-gray-400">{t('memory.l2SourceLine', { count: document.source_count, tokens: document.token_estimate, time: localTime(document.created_at) })}</span>
                  <LayerWindow document={document} />
                  <button type="button" onClick={() => { setEditingL2(true); setEditingL2Content(content) }} disabled={savingL2 || consolidatingL2} className="ml-auto inline-flex shrink-0 items-center gap-1 rounded border border-gray-300 px-2 py-0.5 font-medium text-gray-700 hover:bg-gray-100 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-700"><Pencil size={12} />{t('memory.l2Edit')}</button>
                </div>
                {editingL2 ? (
                  <div className="mt-2 space-y-1.5">
                    <textarea
                      value={editingL2Content}
                      onChange={(e) => setEditingL2Content(e.target.value)}
                      rows={12}
                      className="w-full rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-700 px-2.5 py-2 font-mono text-xs leading-5 text-gray-800 dark:text-gray-100 focus:outline-none focus:ring-1 focus:ring-sky-500"
                    />
                    <div className="flex items-center gap-2">
                      <button type="button" onClick={() => { void handleL2Save(document) }} disabled={savingL2 || !editingL2Content.trim()} className="inline-flex items-center gap-1 rounded border border-sky-300 px-2 py-0.5 text-xs font-medium text-sky-700 hover:bg-sky-100 disabled:opacity-50 dark:border-sky-700 dark:text-sky-200">{savingL2 ? <Loader2 size={12} className="animate-spin" /> : null}{savingL2 ? t('memory.l3Saving') : t('memory.l3Save')}</button>
                      <button type="button" onClick={() => { setEditingL2(false); setEditingL2Content('') }} disabled={savingL2} className="rounded border border-gray-300 px-2 py-0.5 text-xs font-medium text-gray-700 hover:bg-gray-100 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-700">{t('memory.l3Cancel')}</button>
                      <p className="text-xs text-gray-500 dark:text-gray-400">{t('memory.l2SaveOverwriteHint')}</p>
                    </div>
                  </div>
                ) : (<>
                  {repairedLegacyContent && <p className="mt-2 rounded-md border border-sky-200 bg-sky-100/60 px-2.5 py-2 text-xs leading-5 text-sky-800 dark:border-sky-900/70 dark:bg-sky-950/30 dark:text-sky-200">{t('memory.l2LegacyHidden')}</p>}
                  {hasAnalysisPreamble && <p className="mt-2 rounded-md border border-amber-200 bg-amber-50 px-2.5 py-2 text-xs leading-5 text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/30 dark:text-amber-200">{t('memory.l2PreambleWarn')}</p>}
                  <div id="l2-published-content" role="region" aria-label={t('memory.l2Title')} tabIndex={0} className={`mt-2 ${MEMORY_CONTENT_SCROLL_CLASS}`}>
                    <MemoryMarkdown content={content} unwrapDocumentFence />
                  </div>
                </>)}
              </div>
            </div>
          })() : memoryLoadState.l2 === 'ready' && <p className="mt-3 text-xs text-gray-500 dark:text-gray-400">{t('memory.l2Empty')}</p>}
        </article>
        <article className="min-w-0 max-h-[36rem] overflow-y-auto overscroll-contain rounded-xl border border-violet-200 bg-violet-50/40 p-4 dark:border-violet-900/70 dark:bg-violet-950/20">
          <div className="flex items-start gap-2">
            <div className="mt-0.5 rounded-md bg-violet-500/10 p-1.5 text-violet-600 dark:text-violet-300"><Brain size={14} /></div>
            <div className="min-w-0 flex-1 min-h-[62px]"><h2 className="text-sm font-semibold text-gray-800 dark:text-gray-100">{t('memory.l3Title')}</h2><p className="mt-0.5 text-xs leading-5 text-gray-500 dark:text-gray-400 line-clamp-2" title={t('memory.l3Hint')}>{t('memory.l3Hint')}</p></div>
            <button onClick={() => { void handleL3Draft() }} disabled={draftingL3 || !l2Documents.some((document) => document.state === 'published')} className="inline-flex shrink-0 items-center gap-1.5 rounded-md bg-violet-600 px-2.5 py-1.5 text-xs font-medium text-white hover:bg-violet-500 disabled:opacity-50">{draftingL3 ? <Loader2 size={13} className="animate-spin" /> : <Pencil size={13} />}{draftingL3 ? t('memory.l3Drafting') : t('memory.l3CreateDraft')}</button>
          </div>
          {/* 用户自定义添加：放在「创建草案」底下。写入 user_defined 长期
              记忆，自动整理不会删改，并随 L2/L3 整理与注入一起下发给 Agent。 */}
          <div className="mt-3 rounded-md border border-violet-200 bg-white/70 px-3 py-2.5 dark:border-violet-900/70 dark:bg-gray-900/30">
            <button
              type="button"
              onClick={() => setUserMemoryOpen((open) => !open)}
              aria-expanded={userMemoryOpen}
              className="inline-flex items-center gap-1.5 text-sm font-medium text-violet-700 dark:text-violet-300"
              title={t('memory.userDefinedPlaceholder')}
            >
              <Plus size={15} />
              {t('memory.userDefinedAdd')}
              {userMemoryOpen ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
            </button>
            {userMemoryOpen && (
              <div className="mt-2 space-y-2">
                <textarea
                  value={userMemoryContent}
                  onChange={(e) => setUserMemoryContent(e.target.value)}
                  placeholder={t('memory.userDefinedPlaceholder')}
                  rows={3}
                  className="w-full rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-700 px-2.5 py-1.5 text-sm text-gray-800 dark:text-gray-100 focus:outline-none focus:ring-1 focus:ring-violet-500"
                />
                <div className="flex items-center gap-2">
                  <select
                    aria-label={t('memory.userDefinedTypeLabel')}
                    value={userMemoryType}
                    onChange={(e) => setUserMemoryType(e.target.value)}
                    className="rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-700 px-2 py-1.5 text-sm text-gray-800 dark:text-gray-100 focus:outline-none"
                  >
                    {userMemoryTypeOptions.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
                  </select>
                  <button
                    type="button"
                    onClick={() => { void handleAddUserMemory('l3') }}
                    disabled={addingUserMemory || !userMemoryContent.trim()}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-sm font-medium"
                  >
                    {addingUserMemory ? <Loader2 size={15} className="animate-spin" /> : <Plus size={15} />}
                    {t('memory.userDefinedAdd')}
                  </button>
                </div>
              </div>
            )}
          </div>
          {userMemoryErrors.l3 && <InlineActionError text={t('memory.longTermMemoryAddFailed', { error: userMemoryErrors.l3 })} />}
          {userMemorySuccesses.l3 && <InlineActionSuccess text={userMemorySuccesses.l3} />}
          {l3DraftError && <div role="alert" className="mt-3 rounded-md border border-red-200 bg-red-50 px-2.5 py-2 text-xs leading-5 text-red-800 dark:border-red-900/70 dark:bg-red-950/30 dark:text-red-200"><span className="font-medium">{t('memory.l3DraftFailedTitle')}</span>{l3DraftError}</div>}
          <MemorySectionStatus status={memoryLoadState.l3} onRetry={() => { void loadMemoryLayers(true).catch(() => {}) }} />
          <div id="l3-documents-content" role="region" aria-label={t('memory.l3Title')} tabIndex={0} className={`mt-3 space-y-2 border-t border-violet-200/70 pt-3 dark:border-violet-900/70 ${MEMORY_CONTENT_SCROLL_CLASS}`}><UserMemoryList accent="violet" scope="l3" memories={customMemories} />{customStatus === 'error' && <MemorySectionStatus status="error" onRetry={onRetryCustom} />}{visibleL3Documents.slice(0, 2).map((document) => {
            return <div key={document.id} className="min-w-0 rounded-md bg-white/70 px-2.5 py-2 dark:bg-gray-900/30 [content-visibility:auto] [contain-intrinsic-size:auto_320px]">
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs">
                <span className={document.state === 'published' ? 'text-green-600 dark:text-green-300' : document.state === 'archived' ? 'text-gray-500 dark:text-gray-400' : 'text-amber-700 dark:text-amber-300'}>{document.state === 'published' ? t('memory.l3Published') : document.state === 'archived' ? t('memory.l3Archived') : t('memory.l3Draft')}</span>
                <span className="min-w-0 text-gray-500 dark:text-gray-400">{t('memory.l3SourceLine', { count: document.source_count, tokens: document.token_estimate })}</span>
                {document.state === 'draft' && <div className="ml-auto flex shrink-0 items-center gap-1"><button type="button" onClick={() => { setEditingL3Id(document.id); setEditingL3Content(document.content) }} disabled={publishingL3 === document.id || deletingL3 === document.id} className="inline-flex items-center gap-1 rounded border border-gray-300 px-2 py-0.5 font-medium text-gray-700 hover:bg-gray-100 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-700"><Pencil size={12} />{t('memory.l2Edit')}</button><button onClick={() => { void handleL3Publish(document) }} disabled={publishingL3 === document.id || deletingL3 === document.id} className="rounded border border-violet-300 px-2 py-0.5 font-medium text-violet-700 hover:bg-violet-100 disabled:opacity-50 dark:border-violet-700 dark:text-violet-200">{publishingL3 === document.id ? t('memory.l3Publishing') : t('memory.l3ConfirmPublish')}</button><button type="button" onClick={() => setL3DeleteTarget(document)} disabled={publishingL3 === document.id || deletingL3 === document.id} className="inline-flex items-center gap-1 rounded border border-red-200 px-2 py-0.5 font-medium text-red-700 hover:bg-red-50 disabled:opacity-50 dark:border-red-900/70 dark:text-red-300 dark:hover:bg-red-950/30"><Trash2 size={12} />{t('memory.l3DeleteDraft')}</button></div>}
                {document.state === 'published' && <div className="ml-auto flex shrink-0 items-center gap-1"><button type="button" onClick={() => { setEditingL3Id(document.id); setEditingL3Content(document.content) }} disabled={publishingL3 === document.id} className="inline-flex items-center gap-1 rounded border border-gray-300 px-2 py-0.5 font-medium text-gray-700 hover:bg-gray-100 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-700"><Pencil size={12} />{t('memory.l2Edit')}</button></div>}
                {document.state === 'archived' && <div className="ml-auto flex shrink-0 items-center gap-1"><button type="button" onClick={() => setL3DeleteTarget(document)} disabled={deletingL3 === document.id} className="inline-flex items-center gap-1 rounded border border-red-200 px-2 py-0.5 font-medium text-red-700 hover:bg-red-50 disabled:opacity-50 dark:border-red-900/70 dark:text-red-300 dark:hover:bg-red-950/30"><Trash2 size={12} />{t('memory.l3DeleteArchived')}</button></div>}
              </div>
              {editingL3Id === document.id ? (
                <div className="mt-2 space-y-1.5">
                  <textarea
                    value={editingL3Content}
                    onChange={(e) => setEditingL3Content(e.target.value)}
                    rows={12}
                    className="w-full rounded-md border border-gray-300 dark:border-gray-600 bg-white dark:bg-gray-700 px-2.5 py-2 font-mono text-xs leading-5 text-gray-800 dark:text-gray-100 focus:outline-none focus:ring-1 focus:ring-violet-500"
                  />
                  <div className="flex items-center gap-2">
                    {document.state === 'published' ? (
                      <button type="button" onClick={() => { void handleL3SavePublished(document) }} disabled={publishingL3 === document.id || !editingL3Content.trim()} className="inline-flex items-center gap-1 rounded border border-violet-300 px-2 py-0.5 text-xs font-medium text-violet-700 hover:bg-violet-100 disabled:opacity-50 dark:border-violet-700 dark:text-violet-200">{publishingL3 === document.id ? <Loader2 size={12} className="animate-spin" /> : null}{publishingL3 === document.id ? t('memory.l3Saving') : t('memory.l3Save')}</button>
                    ) : null}
                    <button type="button" onClick={() => { setEditingL3Id(null); setEditingL3Content('') }} disabled={publishingL3 === document.id} className="rounded border border-gray-300 px-2 py-0.5 text-xs font-medium text-gray-700 hover:bg-gray-100 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-700">{document.state === 'published' ? t('memory.l3Cancel') : t('memory.l3CancelEdit')}</button>
                    <p className="text-xs text-gray-500 dark:text-gray-400">{document.state === 'published' ? t('memory.l3PublishedEditHint') : t('memory.l3DraftEditHint')}</p>
                  </div>
                </div>
              ) : (
                <div id={`l3-document-${document.id}`} className="mt-2 min-w-0">
                  <MemoryMarkdown content={document.content} unwrapDocumentFence />
                </div>
              )}
            </div>
          })}{invalidL3Drafts.map((document) => <div key={document.id} className="rounded-md border border-amber-200 bg-amber-50/80 px-2.5 py-2 text-xs dark:border-amber-900/70 dark:bg-amber-950/25"><div className="flex flex-wrap items-center gap-x-2 gap-y-1"><span className="font-medium text-amber-800 dark:text-amber-200">{t('memory.l3InvalidDraftBadge')}</span><span className="text-amber-700/80 dark:text-amber-300/80">{t('memory.l3InvalidDraftSource', { count: document.source_count })}</span><button type="button" onClick={() => setL3DeleteTarget(document)} disabled={deletingL3 === document.id} className="ml-auto inline-flex shrink-0 items-center gap-1 rounded border border-red-200 bg-white/70 px-2 py-0.5 font-medium text-red-700 hover:bg-red-50 disabled:opacity-50 dark:border-red-900/70 dark:bg-gray-900/40 dark:text-red-300 dark:hover:bg-red-950/30"><Trash2 size={12} />{deletingL3 === document.id ? t('memory.l3DraftInvalidDeleting') : t('memory.l3DraftInvalidDelete')}</button></div><p className="mt-1.5 leading-5 text-amber-800 dark:text-amber-200">{t('memory.l3InvalidDraftHint')}</p></div>)}{memoryLoadState.l3 === 'ready' && visibleL3Documents.length === 0 && invalidL3Drafts.length === 0 && <p className="text-xs text-gray-500 dark:text-gray-400">{t('memory.l3Empty')}</p>}</div>
        </article>
      </section>

      {/* L3 草案删除确认：仅允许删除未发布的草案。 */}
      {l3DeleteTarget && (
        <Modal labelledBy="memory-l3-delete-title" busy={Boolean(deletingL3)} dismissOnBackdrop onClose={() => setL3DeleteTarget(null)}>
          <div className="w-full max-w-sm space-y-3 rounded-xl border border-gray-200 bg-white p-4 dark:border-gray-700 dark:bg-gray-800">
            <div className="flex items-center gap-2">
              <Trash2 size={18} className="text-red-500" />
              <h3 id="memory-l3-delete-title" className="text-sm font-semibold text-gray-800 dark:text-gray-100">{l3DeleteTarget.state === 'archived' ? t('memory.l3DeleteArchivedTitle') : t('memory.l3DeleteTitle')}</h3>
            </div>
            <p className="text-sm leading-6 text-gray-600 dark:text-gray-300">{t('memory.l3DeleteHint', { kind: l3DeleteTarget.state === 'archived' ? t('memory.l3Archived').toLowerCase() : t('memory.l3Draft').toLowerCase() })}</p>
            <p className="text-xs text-gray-500 dark:text-gray-400">{t('memory.l3SourceLine', { count: l3DeleteTarget.source_count, tokens: l3DeleteTarget.token_estimate })}</p>
            <div className="flex justify-end gap-2">
              <button onClick={() => setL3DeleteTarget(null)} disabled={Boolean(deletingL3)} className="rounded-md border border-gray-300 px-3 py-1.5 text-sm text-gray-600 hover:bg-gray-50 disabled:opacity-50 dark:border-gray-600 dark:text-gray-300 dark:hover:bg-gray-700">{t('common.cancel')}</button>
              <button onClick={() => { void confirmL3DraftDelete() }} disabled={Boolean(deletingL3)} className="inline-flex items-center gap-1 rounded-md bg-red-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-red-500 disabled:opacity-50">{deletingL3 ? <Loader2 size={14} className="animate-spin" /> : <Trash2 size={14} />}{deletingL3 ? t('memory.l3Deleting') : t('memory.l3DeleteDraft')}</button>
            </div>
          </div>
        </Modal>
      )}
    </>
  )
})
