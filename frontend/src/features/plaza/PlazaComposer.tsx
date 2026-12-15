import { useCallback, useEffect, useId, useRef, useState } from 'react'
import { open, save } from '@tauri-apps/plugin-dialog'
import { useTranslation } from 'react-i18next'
import {
  ChevronDown,
  Columns2,
  Download,
  Eye,
  FileText,
  FolderOpen,
  Paperclip,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  RotateCcw,
  Send,
  SlidersHorizontal,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import { MemoryMarkdown } from '../../components/MemoryMarkdown'
import { formatLocalDateTime } from '../../lib/dateTime'
import { useConfirmDialog } from '../../components/ConfirmDialog'
import {
  suggestCardId,
  type PlazaCard,
  type PlazaInstalledCard,
  type PlazaSkillFile,
} from '../../types/plaza'
import { PlazaSkillFiles } from './PlazaSkillFiles'
import { plazaApi } from './api'
import {
  plazaCardClass,
  plazaDangerSmBtnClass,
  plazaEmptyClass,
  plazaGhostBtnClass,
  plazaInputClass,
  plazaNoticeErrorClass,
  plazaNoticeInfoClass,
  plazaNoticeSuccessClass,
  plazaNoticeWarningClass,
  plazaPrimaryBtnClass,
  plazaSecondaryBtnClass,
  plazaSecondarySmBtnClass,
  plazaSegmentedItemClass,
  plazaSegmentedTrackClass,
} from './styles'

const MAX_SUGGESTED_TOPICS = 3
type EditorViewMode = 'edit' | 'split' | 'preview'

/** 「发布」视图：以标题和正文为核心，可选展开补充简介/适用场景/建议主题/许可证，支持编辑/分屏/预览。 */
export function PlazaComposer({
  initialEditCard,
  onConsumedInitialEdit,
  onLibraryMutated,
  onScrollTop,
}: {
  initialEditCard?: PlazaInstalledCard | null
  onConsumedInitialEdit?: () => void
  onLibraryMutated: () => void
  onScrollTop?: () => void
}) {
  const { t } = useTranslation()
  const bodyId = useId()
  const titleInputRef = useRef<HTMLInputElement>(null)
  const [title, setTitle] = useState('')
  const [body, setBody] = useState('')
  const [skillFiles, setSkillFiles] = useState<PlazaSkillFile[]>([])
  const [summary, setSummary] = useState('')
  const [whenToUse, setWhenToUse] = useState('')
  const [license, setLicense] = useState('')
  const [suggestedTopics, setSuggestedTopics] = useState<string[]>([])
  const [topicDraft, setTopicDraft] = useState('')
  const [showMeta, setShowMeta] = useState(false)
  const [viewMode, setViewMode] = useState<EditorViewMode>('edit')
  const [busy, setBusy] = useState<'import' | 'publish' | 'export' | null>(null)
  const [removingId, setRemovingId] = useState<string | null>(null)
  const [exportingId, setExportingId] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [lastPublished, setLastPublished] = useState<{ id: string; title: string } | null>(null)
  const [published, setPublished] = useState<PlazaInstalledCard[]>([])
  const [editing, setEditing] = useState<{ card: PlazaCard } | null>(null)
  const { confirm, confirmDialog } = useConfirmDialog()

  const canSubmit = title.trim().length > 0 && body.trim().length > 0 && !busy
  const hasDraft = Boolean(title.trim() || body.trim() || skillFiles.length || summary.trim() || whenToUse.trim() || license.trim() || suggestedTopics.length)
  const lineCount = body ? body.split(/\r?\n/).length : 0

  const loadPublished = useCallback(async () => {
    try { setPublished(await plazaApi.publishedList()) } catch { /* 列表失败不阻塞写作 */ }
  }, [])
  useEffect(() => { void loadPublished() }, [loadPublished])

  const startEdit = useCallback((card: PlazaInstalledCard) => {
    try {
      const parsed = JSON.parse(card.card_json) as PlazaCard
      setTitle(parsed.title || card.title)
      setBody(parsed.body_md || card.body_md)
      setSkillFiles(parsed.skill_files ?? [])
      const nextSummary = parsed.summary ?? card.summary ?? ''
      const nextWhen = parsed.when_to_use ?? card.when_to_use ?? ''
      const nextLicense = parsed.license ?? card.license ?? ''
      const nextTopics = Array.isArray(parsed.suggested_topics) ? parsed.suggested_topics.slice(0, MAX_SUGGESTED_TOPICS) : []
      setSummary(nextSummary)
      setWhenToUse(nextWhen)
      setLicense(nextLicense)
      setSuggestedTopics(nextTopics)
      setShowMeta(Boolean(nextSummary || nextWhen || nextLicense || nextTopics.length))
      setEditing({ card: parsed })
      setError(null)
      setNotice(null)
      onScrollTop?.()
      requestAnimationFrame(() => titleInputRef.current?.focus())
    } catch {
      setError(t('plaza.editLoadFailed'))
    }
  }, [onScrollTop, t])

  useEffect(() => {
    if (!initialEditCard) return
    startEdit(initialEditCard)
    onConsumedInitialEdit?.()
  }, [initialEditCard, onConsumedInitialEdit, startEdit])

  function clearFields() {
    setEditing(null)
    setTitle('')
    setBody('')
    setSkillFiles([])
    setSummary('')
    setWhenToUse('')
    setLicense('')
    setSuggestedTopics([])
    setTopicDraft('')
    setShowMeta(false)
  }

  async function resetDraft() {
    if (!hasDraft) return
    const confirmed = await confirm({
      title: t('plaza.resetDraftTitle'),
      message: t('plaza.resetDraftMessage'),
      confirmLabel: t('plaza.resetDraftConfirm'),
      tone: 'danger',
    })
    if (!confirmed) return
    clearFields()
    setError(null)
    setNotice(null)
  }

  function addSuggestedTopic() {
    const value = topicDraft.trim()
    if (!value || suggestedTopics.length >= MAX_SUGGESTED_TOPICS) return
    if (!suggestedTopics.some((item) => item.toLowerCase() === value.toLowerCase())) {
      setSuggestedTopics([...suggestedTopics, value])
    }
    setTopicDraft('')
  }

  async function importDocument() {
    setError(null)
    setNotice(null)
    let picked: string | string[] | null
    try {
      picked = await open({
        multiple: false,
        filters: [{ name: t('plaza.documentFilter'), extensions: ['md', 'markdown', 'txt', 'docx', 'doc', 'rtf'] }],
      })
    } catch (cause) {
      setError(t('plaza.importDocFailed', { error: String(cause) }))
      return
    }
    const path = typeof picked === 'string' ? picked : null
    if (!path) return
    if (body.trim()) {
      const replace = await confirm({
        title: t('plaza.replaceBodyTitle'),
        message: t('plaza.replaceBodyMessage'),
        confirmLabel: t('plaza.replaceBodyConfirm'),
        tone: 'danger',
      })
      if (!replace) return
    }
    setBusy('import')
    try {
      const document = await plazaApi.documentImport(path)
      setTitle((current) => current.trim() || document.title)
      setBody(document.body_md)
      setNotice(document.notice ?? t('plaza.importedDocOnly'))
    } catch (cause) {
      setError(t('plaza.importDocFailed', { error: String(cause) }))
    } finally {
      setBusy(null)
    }
  }

  async function importSkillFiles(folder: boolean) {
    setError(null)
    setNotice(null)
    setBusy('import')
    try {
      const imported = await plazaApi.pickSkillFiles(folder, skillFiles)
      if (!imported) return
      if (imported.body_md !== null) {
        if ((body.trim() || skillFiles.length) && !(await confirm({
          title: t('plaza.replaceBodyTitle'),
          message: t('plaza.replaceSkillMessage'),
          confirmLabel: t('plaza.replaceBodyConfirm'),
          tone: 'danger',
        }))) return
        setTitle((current) => current.trim() || imported.title)
        setSummary((current) => current.trim() || imported.summary)
        setBody(imported.body_md)
      }
      setSkillFiles(imported.skill_files)
    } catch (cause) {
      setError(t('plaza.importDocFailed', { error: String(cause) }))
    } finally {
      setBusy(null)
    }
  }

  /** 校验标题与正文并生成卡片 JSON：卡片是完整文档，不预先拆分。 */
  function composeRaw(): string | null {
    if (!title.trim()) {
      setError(t('plaza.titleRequired'))
      return null
    }
    if (!body.trim()) {
      setError(t('plaza.bodyRequired'))
      return null
    }
    const base = editing?.card
    const card: PlazaCard = {
      schema: 'hivedock.plaza.card/v1',
      id: base ? base.id : suggestCardId(title),
      version: base ? base.version + 1 : 1,
      kind: 'memory',
      title: title.trim(),
      summary: summary.trim(),
      when_to_use: whenToUse.trim(),
      author: base?.author ?? null,
      license: license.trim(),
      suggested_topics: suggestedTopics,
      items: [],
      body_md: body,
      ...(skillFiles.length ? { skill_files: skillFiles } : {}),
    }
    return JSON.stringify(card)
  }

  async function publish() {
    setError(null)
    setNotice(null)
    setBusy('publish')
    try {
      const raw = composeRaw()
      if (!raw) return
      const canonical = await plazaApi.canonicalize(raw)
      const attachments = canonical.card.skill_files ?? []
      if (attachments.length && !(await confirm({
        title: t('plaza.confirmFilePublish'),
        message: t('plaza.confirmFileMessage'),
        detailLines: [
          { label: t('plaza.skillFilesLabel'), value: attachments.map((file) => file.path).join('\n') },
          ...(canonical.warnings.length ? [{ label: t('plaza.warningsTitle'), value: canonical.warnings.join('\n') }] : []),
        ],
        confirmLabel: t('plaza.publish'),
        tone: 'danger',
      }))) return
      const saved = await plazaApi.cardSave(canonical.card_json, 'published')
      setLastPublished({ id: saved.card_id, title: saved.title })
      await finishPublish(saved, canonical.card_json)
      clearFields()
      onLibraryMutated()
      await loadPublished()
    } catch (cause) {
      setError(t('plaza.publishFailed', { error: String(cause) }))
    } finally {
      setBusy(null)
    }
  }

  async function finishPublish(card: PlazaInstalledCard, raw: string) {
    try {
      const result = await plazaApi.onlinePublish(raw)
      setNotice(t(result.status === 'not_signed_in' ? 'plaza.onlineLocalOnly' : 'plaza.onlinePublished', { title: card.title }))
    } catch (cause) {
      setError(t('plaza.onlinePublishFailed', { error: String(cause) }))
    }
  }

  async function deleteLastPublished() {
    if (!lastPublished) return
    const confirmed = await confirm({
      title: t('plaza.deleteTitle', { title: lastPublished.title }),
      message: t('plaza.deleteLastMessage', { title: lastPublished.title }),
      confirmLabel: t('plaza.delete'),
      tone: 'danger',
    })
    if (!confirmed) return
    setError(null)
    let remote: string | null = null
    try { remote = (await plazaApi.onlineDelete(lastPublished.id)).status } catch { /* 离线也允许删除本机 */ }
    try {
      await plazaApi.cardUninstall(lastPublished.id)
      setNotice(t(remote === 'deleted' ? 'plaza.deletedOnline' : 'plaza.deletedPublished', { title: lastPublished.title }))
      setLastPublished(null)
      onLibraryMutated()
      await loadPublished()
    } catch (cause) {
      setError(t('plaza.uninstallFailed', { error: String(cause) }))
    }
  }

  async function removePublished(card: PlazaInstalledCard) {
    const confirmed = await confirm({
      title: t('plaza.deleteTitle', { title: card.title }),
      message: t('plaza.deleteMessage', { count: card.memory_count }),
      confirmLabel: t('plaza.delete'),
      tone: 'danger',
    })
    if (!confirmed) return
    setRemovingId(card.card_id)
    setError(null)
    let remote: string | null = null
    try { remote = (await plazaApi.onlineDelete(card.card_id)).status } catch { /* 离线也允许删除本机 */ }
    try {
      await plazaApi.cardUninstall(card.card_id)
      if (editing?.card.id === card.card_id) clearFields()
      if (lastPublished?.id === card.card_id) setLastPublished(null)
      setNotice(t(remote === 'deleted' ? 'plaza.deletedOnline' : 'plaza.deletedPublished', { title: card.title }))
      onLibraryMutated()
      await loadPublished()
    } catch (cause) {
      setError(t('plaza.uninstallFailed', { error: String(cause) }))
    } finally {
      setRemovingId(null)
    }
  }

  async function exportPublishedCard(card: PlazaInstalledCard) {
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
      setNotice(t('plaza.exported', { path: await plazaApi.exportCard(path, card.card_json) }))
    } catch (cause) {
      setError(t('plaza.exportFailed', { error: String(cause) }))
    } finally {
      setExportingId(null)
    }
  }

  async function exportCard() {
    setError(null)
    setNotice(null)
    setBusy('export')
    try {
      const raw = composeRaw()
      if (!raw) return
      const canonical = await plazaApi.canonicalize(raw)
      const path = await save({
        defaultPath: `${canonical.card.id}.json`,
        filters: [{ name: t('plaza.cardFilter'), extensions: ['json'] }],
      })
      if (!path) return
      setNotice(t('plaza.exported', { path: await plazaApi.exportCard(path, canonical.card_json) }))
    } catch (cause) {
      setError(t('plaza.exportFailed', { error: String(cause) }))
    } finally {
      setBusy(null)
    }
  }

  const metaCount = [summary.trim(), whenToUse.trim(), license.trim(), suggestedTopics.length > 0 ? '1' : ''].filter(Boolean).length

  return (
    <div className="w-full space-y-6">
      {notice && (
        <div role="status" className={plazaNoticeSuccessClass}>
          <span className="break-all">{notice}</span>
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

      {lastPublished && (
        <div role="status" className={plazaNoticeInfoClass}>
          <span className="text-xs text-[var(--app-text)]">{t('plaza.deleteLastHint')}</span>
          <button
            type="button"
            onClick={() => { void deleteLastPublished() }}
            disabled={busy === 'publish'}
            className={plazaDangerSmBtnClass}
          >
            <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{t('plaza.deleteLastPublished')}</span>
          </button>
        </div>
      )}

      {editing && (
        <div role="status" className={plazaNoticeInfoClass}>
          <span className="text-xs font-medium text-[var(--app-text)]">
            {t('plaza.editingNotice', { title: editing.card.title, version: editing.card.version + 1 })}
          </span>
          <button type="button" onClick={clearFields} className={plazaSecondarySmBtnClass}>
            {t('plaza.cancelEdit')}
          </button>
        </div>
      )}

      {/* 主创作区：单一表面容器 */}
      <section className={`${plazaCardClass} overflow-hidden`}>
        <div className="border-b border-[var(--app-stroke)] px-5 py-4">
          <div className="flex items-baseline gap-3">
            <input
              ref={titleInputRef}
              id="plaza-compose-title"
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              maxLength={80}
              placeholder={t('plaza.fieldTitlePlaceholder')}
              aria-label={t('plaza.fieldTitle')}
              className="min-w-0 flex-1 border-0 bg-transparent px-0 py-1 text-lg font-semibold text-[var(--app-text)] outline-none placeholder:text-[var(--app-secondary)]/70 focus:shadow-none"
            />
            <span className="shrink-0 text-xs tabular-nums text-[var(--app-secondary)]">
              {title.length} / 80
            </span>
          </div>

          {/* 可选元数据折叠区 */}
          <div className="mt-3 border-t border-[var(--app-stroke)] pt-2.5">
            <button
              type="button"
              aria-expanded={showMeta}
              onClick={() => setShowMeta((value) => !value)}
              className="flex w-full items-center justify-between gap-2 text-left text-xs text-[var(--app-secondary)] transition hover:text-[var(--app-text)]"
            >
              <span className="inline-flex items-center gap-1.5 font-medium">
                <SlidersHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
                <span>{t('plaza.metadataToggle')}</span>
                <span className="font-normal opacity-80">· {t('plaza.metadataToggleHint')}</span>
                {metaCount > 0 && (
                  <span className="rounded-full bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[10px] font-semibold tabular-nums text-[var(--app-accent)]">
                    {metaCount}
                  </span>
                )}
              </span>
              <ChevronDown className={`h-3.5 w-3.5 transition-transform ${showMeta ? 'rotate-180' : ''}`} aria-hidden="true" />
            </button>

            {showMeta && (
              <div className="mt-3 grid grid-cols-1 gap-3.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3.5 md:grid-cols-2">
                <label className="block md:col-span-2">
                  <span className="mb-1 flex items-center justify-between text-xs font-medium text-[var(--app-text)]">
                    <span>{t('plaza.fieldSummary')}</span>
                    <span className="font-normal tabular-nums text-[var(--app-secondary)]">{summary.length} / 200</span>
                  </span>
                  <input
                    value={summary}
                    onChange={(event) => setSummary(event.target.value)}
                    maxLength={200}
                    placeholder={t('plaza.fieldSummaryPlaceholder')}
                    className={`${plazaInputClass} !py-1.5 text-xs`}
                  />
                </label>

                <label className="block">
                  <span className="mb-1 flex items-center justify-between text-xs font-medium text-[var(--app-text)]">
                    <span>{t('plaza.fieldWhenToUse')}</span>
                    <span className="font-normal tabular-nums text-[var(--app-secondary)]">{whenToUse.length} / 120</span>
                  </span>
                  <input
                    value={whenToUse}
                    onChange={(event) => setWhenToUse(event.target.value)}
                    maxLength={120}
                    placeholder={t('plaza.fieldWhenToUsePlaceholder')}
                    className={`${plazaInputClass} !py-1.5 text-xs`}
                  />
                </label>

                <label className="block">
                  <span className="mb-1 block text-xs font-medium text-[var(--app-text)]">{t('plaza.fieldLicense')}</span>
                  <input
                    value={license}
                    onChange={(event) => setLicense(event.target.value)}
                    maxLength={40}
                    placeholder={t('plaza.fieldLicensePlaceholder')}
                    className={`${plazaInputClass} !py-1.5 text-xs`}
                  />
                </label>

                <div className="md:col-span-2">
                  <span className="mb-1.5 block text-xs font-medium text-[var(--app-text)]">
                    {t('plaza.fieldSuggestedTopics')}
                  </span>
                  <div className="flex flex-wrap items-center gap-1.5">
                    {suggestedTopics.map((topic) => (
                      <span
                        key={topic}
                        className="inline-flex items-center gap-1 rounded-full bg-[var(--app-accent-soft)] px-2.5 py-0.5 text-xs font-medium text-[var(--app-accent)]"
                      >
                        <span>{topic}</span>
                        <button
                          type="button"
                          onClick={() => setSuggestedTopics(suggestedTopics.filter((entry) => entry !== topic))}
                          aria-label={t('plaza.delete')}
                          className="rounded-full p-0.5 hover:bg-black/10 dark:hover:bg-white/10"
                        >
                          <X className="h-3 w-3" />
                        </button>
                      </span>
                    ))}
                    {suggestedTopics.length < MAX_SUGGESTED_TOPICS && (
                      <div className="flex min-w-[14rem] flex-1 items-center gap-1.5">
                        <input
                          value={topicDraft}
                          onChange={(event) => setTopicDraft(event.target.value)}
                          onKeyDown={(event) => {
                            if (event.key === 'Enter') {
                              event.preventDefault()
                              addSuggestedTopic()
                            }
                          }}
                          maxLength={40}
                          placeholder={t('plaza.fieldSuggestedTopicsPlaceholder')}
                          className={`${plazaInputClass} !py-1 text-xs`}
                        />
                        <button
                          type="button"
                          onClick={addSuggestedTopic}
                          disabled={!topicDraft.trim()}
                          className={plazaSecondarySmBtnClass}
                        >
                          <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                          <span>{t('plaza.addTopic')}</span>
                        </button>
                      </div>
                    )}
                  </div>
                </div>
              </div>
            )}
          </div>
        </div>

        {/* 正文工具栏 */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--app-stroke)] bg-[var(--app-layer)]/60 px-5 py-2.5">
          <div className="flex flex-wrap items-center gap-3">
            <label htmlFor={bodyId} className="text-xs font-semibold text-[var(--app-text)]">
              {t('plaza.bodyLabel')}
            </label>
            <button
              type="button"
              onClick={() => { void importDocument() }}
              disabled={!!busy}
              className={plazaSecondarySmBtnClass}
            >
              {busy === 'import' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Upload className="h-3.5 w-3.5" />}
              <span>{t(busy === 'import' ? 'plaza.importingDocument' : 'plaza.importDocument')}</span>
            </button>
            <button type="button" disabled={!!busy} className={plazaSecondarySmBtnClass} onClick={() => { void importSkillFiles(true) }}>
              <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
              {t('plaza.importSkillFolder')}
            </button>
            <button type="button" disabled={!!busy} className={plazaSecondarySmBtnClass} onClick={() => { void importSkillFiles(false) }}>
              <Paperclip className="h-3.5 w-3.5" aria-hidden="true" />
              {t('plaza.addScripts')}
            </button>
            <span className="text-xs tabular-nums text-[var(--app-secondary)]">
              {t('plaza.bodyStats', { chars: body.length, lines: lineCount })}
            </span>
          </div>

          <div className={plazaSegmentedTrackClass} role="group" aria-label={t('plaza.bodyMode')}>
            <button
              type="button"
              aria-pressed={viewMode === 'edit'}
              onClick={() => setViewMode('edit')}
              className={`${plazaSegmentedItemClass(viewMode === 'edit')} !px-2.5 !py-1`}
            >
              <Pencil className="h-3 w-3" aria-hidden="true" />
              <span>{t('plaza.bodyEdit')}</span>
            </button>
            <button
              type="button"
              aria-pressed={viewMode === 'split'}
              onClick={() => setViewMode('split')}
              className={`${plazaSegmentedItemClass(viewMode === 'split')} hidden !px-2.5 !py-1 lg:inline-flex`}
            >
              <Columns2 className="h-3 w-3" aria-hidden="true" />
              <span>{t('plaza.bodySplit')}</span>
            </button>
            <button
              type="button"
              aria-pressed={viewMode === 'preview'}
              onClick={() => setViewMode('preview')}
              className={`${plazaSegmentedItemClass(viewMode === 'preview')} !px-2.5 !py-1`}
            >
              <Eye className="h-3 w-3" aria-hidden="true" />
              <span>{t('plaza.bodyPreview')}</span>
            </button>
          </div>
        </div>

        <div className="space-y-2 px-5 pt-3">
          <p className="text-xs leading-5 text-[var(--app-secondary)]">{t('plaza.skillFileHint')}</p>
          <PlazaSkillFiles files={skillFiles} onRemove={busy ? undefined : (path) => {
            setSkillFiles((files) => files.filter((file) => file.path !== path))
          }} />
          {/\bscripts[\\/]/i.test(body) && !skillFiles.some((file) => file.path.startsWith('scripts/')) && (
            <p role="alert" className={plazaNoticeWarningClass}>{t('plaza.attachScriptsReminder')}</p>
          )}
        </div>

        {/* 正文编辑 / 分屏 / 预览区 */}
        <div className="p-5">
          {viewMode === 'preview' ? (
            <div className="min-h-[22rem] rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)]/40 px-4 py-3.5">
              {body.trim()
                ? <div className="app-reading-measure"><MemoryMarkdown content={body} /></div>
                : <p className="text-sm text-[var(--app-secondary)]">{t('plaza.bodyEmptyPreview')}</p>}
            </div>
          ) : viewMode === 'split' ? (
            <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
              <textarea
                id={bodyId}
                value={body}
                onChange={(event) => setBody(event.target.value)}
                rows={18}
                placeholder={t('plaza.bodyPlaceholder')}
                className={`${plazaInputClass} min-h-[24rem] resize-y font-mono text-[13px] leading-6`}
              />
              <div className="max-h-[34rem] min-h-[24rem] overflow-y-auto rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)]/40 px-4 py-3.5">
                {body.trim()
                  ? <MemoryMarkdown content={body} />
                  : <p className="text-sm text-[var(--app-secondary)]">{t('plaza.bodyEmptyPreview')}</p>}
              </div>
            </div>
          ) : (
            <textarea
              id={bodyId}
              value={body}
              onChange={(event) => setBody(event.target.value)}
              rows={16}
              placeholder={t('plaza.bodyPlaceholder')}
              className={`${plazaInputClass} resize-y font-mono text-[13px] leading-6`}
            />
          )}
          <p className="mt-2.5 text-xs leading-5 text-[var(--app-secondary)]">{t('plaza.publishHint')}</p>
        </div>

        <footer className="flex flex-wrap items-center justify-between gap-3 border-t border-[var(--app-stroke)] bg-[var(--app-layer)]/50 px-5 py-3">
          <div className="flex flex-wrap items-center gap-2">
            <button type="button" onClick={() => { void publish() }} disabled={!canSubmit} className={plazaPrimaryBtnClass}>
              {busy === 'publish' ? <Loader2 className="h-4 w-4 animate-spin" /> : <Send className="h-4 w-4" />}
              <span>
                {t(editing
                  ? (busy === 'publish' ? 'plaza.updatePublishing' : 'plaza.updatePublish')
                  : (busy === 'publish' ? 'plaza.publishing' : 'plaza.publish'))}
              </span>
            </button>
            <button type="button" onClick={() => { void exportCard() }} disabled={!canSubmit} className={plazaSecondaryBtnClass}>
              {busy === 'export' ? <Loader2 className="h-4 w-4 animate-spin" /> : <Download className="h-4 w-4" />}
              <span>{t(busy === 'export' ? 'plaza.exporting' : 'plaza.exportCard')}</span>
            </button>
          </div>
          {hasDraft && !editing && (
            <button type="button" onClick={() => { void resetDraft() }} disabled={!!busy} className={plazaGhostBtnClass}>
              <RotateCcw className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{t('plaza.resetDraft')}</span>
            </button>
          )}
        </footer>
      </section>

      {/* 我的发布列表 */}
      <section className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
            <span>{t('plaza.myPublished')}</span>
            {published.length > 0 && (
              <span className="rounded-full bg-[var(--app-layer)] px-2 py-0.5 text-xs font-medium tabular-nums text-[var(--app-secondary)]">
                {published.length}
              </span>
            )}
          </h2>
          <button type="button" onClick={() => { void loadPublished() }} className={plazaGhostBtnClass}>
            <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{t('plaza.refreshPublished')}</span>
          </button>
        </div>

        {published.length === 0 ? (
          <div className={plazaEmptyClass}>
            <FileText className="h-7 w-7 text-[var(--app-secondary)]/55" aria-hidden="true" />
            <p className="text-sm text-[var(--app-secondary)]">{t('plaza.publishedEmpty')}</p>
          </div>
        ) : (
          <ul className="divide-y divide-[var(--app-stroke)] overflow-hidden rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)]">
            {published.map((card) => {
              const isEditingThis = editing?.card.id === card.card_id
              return (
                <li
                  key={card.card_id}
                  className={`flex flex-wrap items-center justify-between gap-3 px-4 py-3 transition-colors ${
                    isEditingThis ? 'bg-[var(--app-selected)]' : 'hover:bg-[var(--app-hover)]/60'
                  }`}
                >
                  <div className="min-w-0 flex-1">
                    <p className="flex flex-wrap items-center gap-2 text-sm font-medium text-[var(--app-text)]">
                      <span className="break-words">{card.title}</span>
                      <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-[var(--app-secondary)]">
                        {t('plaza.version', { version: card.version })}
                      </span>
                    </p>
                    {card.summary && (
                      <p className="mt-0.5 truncate text-xs text-[var(--app-secondary)]">{card.summary}</p>
                    )}
                    <p className="mt-0.5 text-xs tabular-nums text-[var(--app-secondary)]">
                      {t('plaza.updatedAtLabel', { time: formatLocalDateTime(card.updated_at) })}
                    </p>
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5">
                    <button type="button" onClick={() => startEdit(card)} className={plazaSecondarySmBtnClass}>
                      <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
                      <span>{t('plaza.edit')}</span>
                    </button>
                    {card.card_json && (
                      <button
                        type="button"
                        onClick={() => { void exportPublishedCard(card) }}
                        disabled={exportingId === card.card_id}
                        className={plazaSecondarySmBtnClass}
                      >
                        {exportingId === card.card_id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Download className="h-3.5 w-3.5" />}
                        <span>{t('plaza.exportAction')}</span>
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={() => { void removePublished(card) }}
                      disabled={removingId === card.card_id}
                      className={plazaDangerSmBtnClass}
                    >
                      {removingId === card.card_id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Trash2 className="h-3.5 w-3.5" />}
                      <span>{t('plaza.delete')}</span>
                    </button>
                  </div>
                </li>
              )
            })}
          </ul>
        )}
      </section>

      {confirmDialog}
    </div>
  )
}
