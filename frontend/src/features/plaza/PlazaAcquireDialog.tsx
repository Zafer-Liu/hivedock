import { useEffect, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  ArrowRight,
  Brain,
  Check,
  ClipboardCopy,
  Code2,
  Eye,
  Loader2,
  RefreshCw,
  Sparkles,
  Wrench,
  X,
} from 'lucide-react'
import { Modal } from '../../components/Modal'
import { MemoryMarkdown } from '../../components/MemoryMarkdown'
import type { PlazaCardPreview, PlazaInstalledCard, PlazaSkillFile, PlazaSplitItem } from '../../types/plaza'
import { PlazaSkillFiles } from './PlazaSkillFiles'
import { plazaApi } from './api'
import {
  plazaFilterChipClass,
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

const MAX_TOPICS = 2

function sameName(left: string, right: string) {
  return left.trim().toLowerCase() === right.trim().toLowerCase()
}

/**
 * 卡片详情与获取弹窗：左侧直览完整正文（支持渲染/原文切换），右侧选择获取方式
 *（作为技能、作为提示词，或用使用者自己的模型拆分成记忆条目后勾选写入）。
 */
export function PlazaAcquireDialog({
  preview,
  raw,
  onClose,
  onInstalled,
  onOpenSkills,
}: {
  preview: PlazaCardPreview
  raw: string
  onClose: () => void
  onInstalled: (card: PlazaInstalledCard) => void
  onOpenSkills?: () => void
}) {
  const { t } = useTranslation()
  const titleId = useId()
  const topicInputId = useId()
  const { card } = preview
  const fullText = card.body_md.trim() ? card.body_md : card.items.map((item) => item.content).join('\n\n')
  const [contentView, setContentView] = useState<'rendered' | 'raw'>('rendered')
  const [mode, setMode] = useState<'skill' | 'prompt' | 'memory'>('skill')
  const [busy, setBusy] = useState<null | 'skill' | 'split' | 'install'>(null)
  const [error, setError] = useState<string | null>(null)
  const [requestedSkillName, setRequestedSkillName] = useState(card.id)
  const [skillName, setSkillName] = useState<string | null>(null)
  const [skillFiles, setSkillFiles] = useState<PlazaSkillFile[]>(card.skill_files ?? [])
  const [trustFiles, setTrustFiles] = useState(false)
  const missingScripts = /\bscripts[\\/]/i.test(fullText) && !skillFiles.some((file) => file.path.startsWith('scripts/'))
  const [copied, setCopied] = useState(false)
  const [items, setItems] = useState<Array<PlazaSplitItem & { checked: boolean }>>([])
  const [selected, setSelected] = useState<string[]>(() => preview.suggested_topic_ids.slice(0, MAX_TOPICS))
  const [newChoices, setNewChoices] = useState<string[]>(preview.suggested_new_topics)
  const [newSelected, setNewSelected] = useState<string[]>(() => preview.suggested_new_topics.slice(
    0,
    Math.max(0, MAX_TOPICS - Math.min(MAX_TOPICS, preview.suggested_topic_ids.length)),
  ))
  const [draftTopic, setDraftTopic] = useState('')

  const checkedItems = items.filter((item) => item.checked)
  const totalTopics = selected.length + newSelected.length
  const topicsFull = totalTopics >= MAX_TOPICS
  const lineCount = fullText ? fullText.split(/\r?\n/).length : 0

  useEffect(() => {
    if (!copied) return
    const timer = setTimeout(() => setCopied(false), 2500)
    return () => clearTimeout(timer)
  }, [copied])

  async function addScripts() {
    setError(null)
    setBusy('skill')
    try {
      const picked = await plazaApi.pickSkillFiles(false, skillFiles)
      if (!picked) return
      setSkillFiles(picked.skill_files)
      setTrustFiles(false)
    } catch (cause) {
      setError(t('plaza.importDocFailed', { error: String(cause) }))
    } finally {
      setBusy(null)
    }
  }

  async function installSkill() {
    if (skillFiles.length && !trustFiles) return
    setError(null)
    setBusy('skill')
    try {
      // 本机补充的脚本仅参与这次技能安装；复制正文、提炼记忆仍使用原卡片。
      const payload = JSON.stringify({ ...card, skill_files: skillFiles.length ? skillFiles : undefined })
      setSkillName(await plazaApi.installSkill(payload, requestedSkillName, trustFiles))
    } catch (cause) {
      setError(t('plaza.skillFailed', { error: String(cause) }))
    } finally {
      setBusy(null)
    }
  }

  async function copyFullText() {
    setError(null)
    try {
      await navigator.clipboard.writeText(fullText)
      setCopied(true)
    } catch (cause) {
      setError(t('plaza.copyFailed', { error: String(cause) }))
    }
  }

  async function splitWithModel() {
    setError(null)
    setBusy('split')
    try {
      const found = await plazaApi.splitCard(raw)
      setItems(found.map((item) => ({ ...item, checked: true })))
    } catch (cause) {
      setError(t('plaza.splitFailed', { error: String(cause) }))
    } finally {
      setBusy(null)
    }
  }

  function toggleItem(index: number) {
    setItems((current) => current.map((item, position) => (position === index ? { ...item, checked: !item.checked } : item)))
  }

  function toggleExisting(id: string) {
    setSelected((current) => current.includes(id) ? current.filter((value) => value !== id) : topicsFull ? current : [...current, id])
  }

  function toggleNew(name: string) {
    setNewSelected((current) => current.includes(name) ? current.filter((value) => value !== name) : topicsFull ? current : [...current, name])
  }

  function addDraftTopic() {
    const name = draftTopic.trim()
    if (!name) return
    const existing = preview.topics.find((topic) => sameName(topic.name, name))
    if (existing) {
      if (!selected.includes(existing.id) && !topicsFull) setSelected([...selected, existing.id])
    } else {
      if (!newChoices.some((choice) => sameName(choice, name))) setNewChoices([...newChoices, name])
      if (!newSelected.some((choice) => sameName(choice, name)) && !topicsFull) setNewSelected([...newSelected, name])
    }
    setDraftTopic('')
  }

  async function installMemories() {
    if (!checkedItems.length || totalTopics < 1) return
    setError(null)
    setBusy('install')
    try {
      const installed = await plazaApi.cardInstall(
        raw,
        checkedItems.map(({ content, memory_type }) => ({ content, memory_type })),
        selected,
        newSelected,
        'imported',
      )
      onInstalled(installed)
    } catch (cause) {
      setError(t('plaza.installFailed', { error: String(cause) }))
      setBusy(null)
    }
  }

  const modes: Array<{ id: 'skill' | 'prompt' | 'memory'; label: string; icon: typeof Wrench }> = [
    { id: 'skill', label: 'plaza.modeSkill', icon: Wrench },
    { id: 'prompt', label: 'plaza.modePrompt', icon: ClipboardCopy },
    { id: 'memory', label: 'plaza.modeMemory', icon: Brain },
  ]

  const memoryBlocker = items.length > 0
    ? (!checkedItems.length && totalTopics < 1
      ? t('plaza.memorySelectRequired')
      : !checkedItems.length
        ? t('plaza.memoryNeedItem')
        : totalTopics < 1
          ? t('plaza.memoryNeedTopic')
          : null)
    : null

  return (
    <Modal labelledBy={titleId} busy={!!busy} dismissOnBackdrop={!busy} onClose={onClose}>
      <div className="flex max-h-[88vh] w-full max-w-[min(72rem,94vw)] flex-col overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] shadow-xl">
        <header className="flex items-start justify-between gap-4 border-b border-[var(--app-stroke)] px-5 py-4">
          <div className="min-w-0 flex-1">
            <h2 id={titleId} className="flex flex-wrap items-center gap-2 text-base font-semibold text-[var(--app-text)]">
              <span className="break-words">{card.title}</span>
              <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 text-xs font-medium tabular-nums text-[var(--app-secondary)]">
                {t('plaza.version', { version: card.version })}
              </span>
            </h2>
            {card.summary && (
              <p className="mt-1 text-sm leading-relaxed text-[var(--app-secondary)]">{card.summary}</p>
            )}
            {(card.when_to_use || card.author?.name || card.license) && (
              <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-[var(--app-secondary)]">
                {card.when_to_use && <span>{t('plaza.whenToUse', { text: card.when_to_use })}</span>}
                {card.author?.name && <span>{t('plaza.byAuthor', { name: card.author.name })}</span>}
                {card.license && (
                  <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 text-[11px]">
                    {t('plaza.license', { license: card.license })}
                  </span>
                )}
              </div>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            disabled={!!busy}
            aria-label={t('plaza.closeDialog')}
            className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] disabled:opacity-40"
          >
            <X className="h-4 w-4" />
          </button>
        </header>

        <div className="grid min-h-0 flex-1 grid-cols-1 overflow-hidden lg:grid-cols-[minmax(0,1.25fr)_minmax(21rem,0.95fr)]">
          {/* 左侧：正文阅读与风险提示 */}
          <div className="flex min-h-0 flex-col border-b border-[var(--app-stroke)] lg:border-b-0 lg:border-r">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--app-stroke)] bg-[var(--app-layer)]/60 px-5 py-2.5">
              <span className="text-xs font-semibold text-[var(--app-text)]">{t('plaza.documentBodyTitle')}</span>
              <div className="flex items-center gap-2">
                <div role="group" aria-label={t('plaza.bodyMode')} className={plazaSegmentedTrackClass}>
                  <button
                    type="button"
                    aria-pressed={contentView === 'rendered'}
                    onClick={() => setContentView('rendered')}
                    className={`${plazaSegmentedItemClass(contentView === 'rendered')} !px-2 !py-1`}
                  >
                    <Eye className="h-3 w-3" aria-hidden="true" />
                    <span>{t('plaza.contentTabRendered')}</span>
                  </button>
                  <button
                    type="button"
                    aria-pressed={contentView === 'raw'}
                    onClick={() => setContentView('raw')}
                    className={`${plazaSegmentedItemClass(contentView === 'raw')} !px-2 !py-1`}
                  >
                    <Code2 className="h-3 w-3" aria-hidden="true" />
                    <span>{t('plaza.contentTabRaw')}</span>
                  </button>
                </div>
                <button
                  type="button"
                  onClick={() => { void copyFullText() }}
                  disabled={!fullText.trim()}
                  className={plazaGhostBtnClass}
                >
                  {copied ? <Check className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" /> : <ClipboardCopy className="h-3.5 w-3.5" />}
                  <span>{t(copied ? 'plaza.copied' : 'plaza.copyBody')}</span>
                </button>
              </div>
            </div>

            <div className="min-h-0 flex-1 space-y-3 overflow-y-auto px-5 py-4">
              {preview.installed && (
                <div role="status" className={plazaNoticeInfoClass}>
                  <span>
                    {preview.installed.same_content
                      ? t('plaza.installedSame')
                      : t('plaza.installedOther', { version: preview.installed.version })}
                  </span>
                </div>
              )}

              {preview.warnings.length > 0 && (
                <div role="alert" className={`${plazaNoticeWarningClass} !flex-col !gap-1.5`}>
                  <p className="flex items-center gap-2 font-medium">
                    <AlertTriangle className="h-4 w-4 shrink-0" aria-hidden="true" />
                    <span>{t('plaza.warningsTitle')}</span>
                  </p>
                  <ul className="list-disc space-y-0.5 pl-6 text-xs leading-5">
                    {preview.warnings.map((warning) => <li key={warning}>{warning}</li>)}
                  </ul>
                </div>
              )}

              {!fullText.trim() ? (
                <p className="py-6 text-sm text-[var(--app-secondary)]">{t('plaza.bodyEmptyPreview')}</p>
              ) : contentView === 'rendered' ? (
                <div className="app-reading-measure">
                  <MemoryMarkdown content={fullText} />
                </div>
              ) : (
                <pre className="whitespace-pre-wrap break-words rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3.5 font-mono text-xs leading-6 text-[var(--app-text)]">
                  {fullText}
                </pre>
              )}
            </div>
          </div>

          {/* 右侧：获取与使用方式 */}
          <div className="flex min-h-0 flex-col bg-[var(--app-layer)]/45">
            <div className="border-b border-[var(--app-stroke)] px-5 py-3">
              <div role="group" aria-label={t('plaza.acquireMode')} className={`${plazaSegmentedTrackClass} w-full`}>
                {modes.map(({ id, label, icon: Icon }) => (
                  <button
                    key={id}
                    type="button"
                    aria-pressed={mode === id}
                    onClick={() => { setMode(id); setError(null) }}
                    className={`${plazaSegmentedItemClass(mode === id)} flex-1`}
                  >
                    <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>{t(label)}</span>
                  </button>
                ))}
              </div>
            </div>

            <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4">
              {mode === 'skill' && (
                <section className="space-y-3.5">
                  <p className="text-sm leading-6 text-[var(--app-secondary)]">{t('plaza.skillModeHint')}</p>
                  {skillName ? (
                    <div className="space-y-3">
                      <div role="status" className={plazaNoticeSuccessClass}>
                        <span>{t('plaza.skillInstalled', { name: skillName })}</span>
                      </div>
                      {onOpenSkills && (
                        <button
                          type="button"
                          onClick={() => {
                            onClose()
                            onOpenSkills()
                          }}
                          className={plazaSecondarySmBtnClass}
                        >
                          <span>{t('plaza.goSkills')}</span>
                          <ArrowRight className="h-3.5 w-3.5" aria-hidden="true" />
                        </button>
                      )}
                    </div>
                  ) : (
                    <div className="space-y-3">
                      <label className="block space-y-1.5 text-sm text-[var(--app-text)]">
                        <span>{t('plaza.skillName')}</span>
                        <input
                          className={plazaInputClass}
                          value={requestedSkillName}
                          onChange={(event) => setRequestedSkillName(event.target.value)}
                          disabled={!!busy}
                          maxLength={80}
                          spellCheck={false}
                        />
                        <span className="block text-xs text-[var(--app-secondary)] [overflow-wrap:anywhere]">
                          {t('plaza.skillNameHint', { name: requestedSkillName.trim() || card.id })}
                        </span>
                      </label>
                      {missingScripts && <p role="alert" className={plazaNoticeWarningClass}>{t('plaza.missingScripts')}</p>}
                      <PlazaSkillFiles files={skillFiles} onRemove={busy ? undefined : (path) => {
                        setSkillFiles((files) => files.filter((file) => file.path !== path))
                        setTrustFiles(false)
                      }} />
                      <button type="button" onClick={() => { void addScripts() }} disabled={!!busy} className={plazaSecondarySmBtnClass}>
                        {t('plaza.addLocalScripts')}
                      </button>
                      {skillFiles.length > 0 && (
                        <label className="flex items-start gap-2 text-xs leading-5 text-[var(--app-text)]">
                          <input type="checkbox" checked={trustFiles} disabled={!!busy} onChange={(event) => setTrustFiles(event.target.checked)} className="mt-1" />
                          {t('plaza.trustSkillFiles')}
                        </label>
                      )}
                      <div>
                        <button
                          type="button"
                          onClick={() => { void installSkill() }}
                          disabled={!!busy || !requestedSkillName.trim() || (skillFiles.length > 0 && !trustFiles)}
                          className={plazaPrimaryBtnClass}
                          data-autofocus
                        >
                          {busy === 'skill' ? <Loader2 className="h-4 w-4 animate-spin" /> : <Wrench className="h-4 w-4" />}
                          <span>{t(skillFiles.length ? 'plaza.installWithFiles' : 'plaza.installSkill')}</span>
                        </button>
                      </div>
                    </div>
                  )}
                </section>
              )}

              {mode === 'prompt' && (
                <section className="space-y-3.5">
                  <p className="text-sm leading-6 text-[var(--app-secondary)]">{t('plaza.promptModeHint')}</p>
                  <div className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3.5 py-3 text-xs leading-5 text-[var(--app-secondary)] tabular-nums">
                    {t('plaza.promptStats', { chars: fullText.length, lines: lineCount })}
                  </div>
                  <button
                    type="button"
                    onClick={() => { void copyFullText() }}
                    disabled={!fullText.trim()}
                    className={plazaPrimaryBtnClass}
                  >
                    {copied ? <Check className="h-4 w-4" /> : <ClipboardCopy className="h-4 w-4" />}
                    <span>{t(copied ? 'plaza.copied' : 'plaza.copyFullText')}</span>
                  </button>
                </section>
              )}

              {mode === 'memory' && (
                <section className="space-y-4">
                  <p className="text-sm leading-6 text-[var(--app-secondary)]">{t('plaza.memoryModeHint')}</p>

                  {items.length === 0 ? (
                    <button
                      type="button"
                      onClick={() => { void splitWithModel() }}
                      disabled={!!busy}
                      className={plazaPrimaryBtnClass}
                    >
                      {busy === 'split' ? <Loader2 className="h-4 w-4 animate-spin" /> : <Sparkles className="h-4 w-4" />}
                      <span>{t(busy === 'split' ? 'plaza.splitting' : 'plaza.splitWithModel')}</span>
                    </button>
                  ) : (
                    <>
                      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--app-secondary)]">
                        <span className="font-medium tabular-nums text-[var(--app-text)]">
                          {t('plaza.selectedCount', { count: checkedItems.length, total: items.length })}
                        </span>
                        <div className="flex items-center gap-2">
                          <button
                            type="button"
                            onClick={() => setItems((current) => current.map((item) => ({ ...item, checked: true })))}
                            className="font-medium text-[var(--app-accent)] hover:underline"
                          >
                            {t('plaza.selectAll')}
                          </button>
                          <button
                            type="button"
                            onClick={() => setItems((current) => current.map((item) => ({ ...item, checked: false })))}
                            className="font-medium text-[var(--app-secondary)] hover:text-[var(--app-text)] hover:underline"
                          >
                            {t('plaza.clearAll')}
                          </button>
                          <button
                            type="button"
                            onClick={() => { void splitWithModel() }}
                            disabled={!!busy}
                            className="inline-flex items-center gap-1 font-medium text-[var(--app-secondary)] hover:text-[var(--app-text)] disabled:opacity-45"
                          >
                            <RefreshCw className={`h-3 w-3 ${busy === 'split' ? 'animate-spin' : ''}`} />
                            <span>{t('plaza.splitAgain')}</span>
                          </button>
                        </div>
                      </div>

                      <ol className="max-h-64 space-y-2 overflow-y-auto pr-1">
                        {items.map((item, index) => (
                          <li key={index}>
                            <label className={`flex cursor-pointer items-start gap-2.5 rounded-lg border px-3 py-2.5 text-sm transition ${
                              item.checked
                                ? 'border-[var(--app-accent)]/40 bg-[var(--app-surface)]'
                                : 'border-[var(--app-stroke)] bg-[var(--app-surface)]/50 opacity-70'
                            }`}>
                              <input
                                type="checkbox"
                                checked={item.checked}
                                onChange={() => toggleItem(index)}
                                className="mt-0.5 h-4 w-4 shrink-0"
                              />
                              <div className="min-w-0 flex-1">
                                <span className="mr-1.5 inline-block rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--app-accent)]">
                                  {t(`memory.type.${item.memory_type}`, { defaultValue: item.memory_type })}
                                </span>
                                <span className="whitespace-pre-wrap break-words text-[13px] leading-5 text-[var(--app-text)]">
                                  {item.content}
                                </span>
                              </div>
                            </label>
                          </li>
                        ))}
                      </ol>

                      <div className="space-y-2.5 border-t border-[var(--app-stroke)] pt-3.5">
                        <div>
                          <h3 className="text-xs font-semibold text-[var(--app-text)]">{t('plaza.topicsTitle')}</h3>
                          <p className="mt-1 text-xs leading-5 text-[var(--app-secondary)]">{t('plaza.topicsHint')}</p>
                        </div>
                        <div className="flex flex-wrap gap-1.5" role="group" aria-label={t('plaza.topicsTitle')}>
                          {preview.topics.length === 0 && newChoices.length === 0 && (
                            <span className="text-xs text-[var(--app-secondary)]">{t('plaza.noTopics')}</span>
                          )}
                          {preview.topics.map((topic) => {
                            const active = selected.includes(topic.id)
                            return (
                              <button
                                key={topic.id}
                                type="button"
                                aria-pressed={active}
                                disabled={!active && topicsFull}
                                onClick={() => toggleExisting(topic.id)}
                                className={plazaFilterChipClass(active)}
                              >
                                <span>{topic.name}</span>
                                {topic.memory_count > 0 && (
                                  <span className="opacity-70 tabular-nums">{topic.memory_count}</span>
                                )}
                              </button>
                            )
                          })}
                          {newChoices.map((name) => {
                            const active = newSelected.includes(name)
                            return (
                              <button
                                key={`new:${name}`}
                                type="button"
                                aria-pressed={active}
                                disabled={!active && topicsFull}
                                onClick={() => toggleNew(name)}
                                className={plazaFilterChipClass(active)}
                              >
                                {t('plaza.newTopic', { name })}
                              </button>
                            )
                          })}
                        </div>
                        <div className="flex gap-2">
                          <label htmlFor={topicInputId} className="sr-only">{t('plaza.newTopicPlaceholder')}</label>
                          <input
                            id={topicInputId}
                            value={draftTopic}
                            onChange={(event) => setDraftTopic(event.target.value)}
                            onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); addDraftTopic() } }}
                            maxLength={40}
                            placeholder={t('plaza.newTopicPlaceholder')}
                            disabled={!!busy || topicsFull}
                            className={`${plazaInputClass} !py-1.5 text-xs`}
                          />
                          <button
                            type="button"
                            onClick={addDraftTopic}
                            disabled={!!busy || topicsFull || !draftTopic.trim()}
                            className={plazaSecondarySmBtnClass}
                          >
                            {t('plaza.addTopic')}
                          </button>
                        </div>
                      </div>
                    </>
                  )}
                </section>
              )}

              {error && (
                <div role="alert" className={plazaNoticeErrorClass}>
                  <span className="break-all text-xs">{error}</span>
                </div>
              )}
            </div>
          </div>
        </div>

        <footer className="flex flex-wrap items-center justify-between gap-3 border-t border-[var(--app-stroke)] bg-[var(--app-surface)] px-5 py-3">
          <div className="min-w-0 flex-1 text-xs text-[var(--app-secondary)]">
            {mode === 'memory' && memoryBlocker && <span>{memoryBlocker}</span>}
          </div>
          <div className="flex items-center gap-2">
            <button type="button" onClick={onClose} disabled={!!busy} className={plazaSecondaryBtnClass}>
              {t('plaza.cancel')}
            </button>
            {mode === 'memory' && items.length > 0 && (
              <button
                type="button"
                onClick={() => { void installMemories() }}
                disabled={!!busy || !checkedItems.length || totalTopics < 1}
                className={plazaPrimaryBtnClass}
              >
                {busy === 'install' ? <Loader2 className="h-4 w-4 animate-spin" /> : <Check className="h-4 w-4" />}
                <span>{t('plaza.installSelected', { count: checkedItems.length })}</span>
              </button>
            )}
          </div>
        </footer>
      </div>
    </Modal>
  )
}
