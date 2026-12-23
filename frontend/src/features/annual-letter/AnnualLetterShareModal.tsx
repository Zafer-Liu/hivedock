import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { invoke } from '@tauri-apps/api/core'
import { save } from '@tauri-apps/plugin-dialog'
import { Check, Copy, Download, ImageDown, Loader2, X } from 'lucide-react'
import { Modal } from '../../components/Modal'
import {
  defaultPosterThemeForAppTheme,
  formatWarmDate,
  letterNonPunctuationCount,
} from '../../lib/annualLetterFormat'
import { useAnnualLetterStore } from '../../store/annualLetterStore'
import { useTheme } from '../../theme'
import type { LetterPosterTheme } from '../../types/annualLetter'
import {
  renderLetterPosterPng,
  renderLetterPosterPngBlob,
  renderLetterPosterToCanvas,
  type RenderedPosterMetrics,
} from './exportPoster'

const POSTER_THEMES: readonly { id: LetterPosterTheme; swatch: string; border: string }[] = [
  { id: 'beeswax', swatch: '#FCF7EA', border: '#D9B675' },
  { id: 'cream', swatch: '#FCF9F2', border: '#D6C7B2' },
  { id: 'midnight', swatch: '#17130E', border: '#F5B83D' },
]

export function AnnualLetterShareModal() {
  const { t, i18n } = useTranslation()
  const { theme: appTheme } = useTheme()
  const letter = useAnnualLetterStore((s) => s.sharingLetter)
  const overview = useAnnualLetterStore((s) => s.overview)
  const fontMode = useAnnualLetterStore((s) => s.fontMode)
  const setFontMode = useAnnualLetterStore((s) => s.setFontMode)
  const closeShareModal = useAnnualLetterStore((s) => s.closeShareModal)

  const [posterTheme, setPosterTheme] = useState<LetterPosterTheme>(() =>
    defaultPosterThemeForAppTheme(appTheme),
  )
  const [metrics, setMetrics] = useState<RenderedPosterMetrics | null>(null)
  const [rendering, setRendering] = useState(false)
  const [savingPng, setSavingPng] = useState(false)
  const [copyingImg, setCopyingImg] = useState(false)
  const [exportingMd, setExportingMd] = useState(false)
  const [feedback, setFeedback] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)

  const canvasRef = useRef<HTMLCanvasElement | null>(null)

  useEffect(() => {
    setPosterTheme(defaultPosterThemeForAppTheme(appTheme))
  }, [appTheme, letter?.id])

  const posterOptions = useMemo(() => {
    if (!letter) return null
    const warmDate = formatWarmDate(letter.created_at, i18n.language)
    const days = letter.evidence_summary.active_days_count || overview?.active_days_count || 0
    const memoryCount = Math.max(letter.evidence_summary.total_year_l1 || 0, letter.memory_count)
    return {
      theme: posterTheme,
      fontMode,
      locale: i18n.language,
      headerStamp: t('memory.letter.posterHeaderStamp', { year: letter.year }),
      subtitle: days > 0
        ? t('memory.letter.posterSubtitleDays', { days, count: memoryCount })
        : t('memory.letter.posterSubtitleCount', { year: letter.year, count: memoryCount }),
      signName: t('memory.letter.posterSignName'),
      signDate: t('memory.letter.writtenOnWarm', { date: warmDate }),
      brandTagline: t('memory.letter.posterBrandTagline'),
      brandFootnote: t('memory.letter.posterBrandFootnote', { year: letter.year }),
    }
  }, [letter, overview?.active_days_count, posterTheme, fontMode, i18n.language, t])

  useEffect(() => {
    if (!letter || !posterOptions || !canvasRef.current) return
    let cancelled = false
    setRendering(true)
    void renderLetterPosterToCanvas(canvasRef.current, letter, posterOptions)
      .then((res) => {
        if (!cancelled) setMetrics(res)
      })
      .catch((error) => {
        if (!cancelled) setFeedback({ kind: 'err', text: t('memory.letter.exportFailed', { error: String(error) }) })
      })
      .finally(() => {
        if (!cancelled) setRendering(false)
      })
    return () => {
      cancelled = true
    }
  }, [letter, posterOptions, t])

  if (!letter || !posterOptions) return null

  const flashFeedback = (kind: 'ok' | 'err', text: string) => {
    setFeedback({ kind, text })
    if (kind === 'ok') {
      window.setTimeout(() => setFeedback((cur) => (cur?.text === text ? null : cur)), 2500)
    }
  }

  const safeBaseName = `hivedock-${letter.year}-annual-letter`
  const unitCount = letterNonPunctuationCount(letter.content, i18n.language)

  const handleSavePng = async () => {
    if (savingPng) return
    setSavingPng(true)
    try {
      const path = await save({
        defaultPath: `${safeBaseName}-${posterTheme}.png`,
        filters: [{ name: 'PNG Image', extensions: ['png'] }],
      })
      if (!path) return
      const bytes = await renderLetterPosterPng(letter, posterOptions)
      await invoke('memory_annual_letter_export_png', { path, bytes: Array.from(bytes) })
      flashFeedback('ok', t('memory.letter.exportedPng'))
    } catch (error) {
      flashFeedback('err', t('memory.letter.exportFailed', { error: String(error) }))
    } finally {
      setSavingPng(false)
    }
  }

  const handleCopyImage = async () => {
    if (copyingImg) return
    setCopyingImg(true)
    try {
      if (typeof ClipboardItem === 'undefined' || !navigator.clipboard?.write) {
        flashFeedback('err', t('memory.letter.copyImageUnsupported'))
        return
      }
      const blob = await renderLetterPosterPngBlob(letter, posterOptions)
      await navigator.clipboard.write([new ClipboardItem({ 'image/png': blob })])
      flashFeedback('ok', t('memory.letter.copiedImage'))
    } catch {
      flashFeedback('err', t('memory.letter.copyImageUnsupported'))
    } finally {
      setCopyingImg(false)
    }
  }

  const handleExportMd = async () => {
    if (exportingMd) return
    setExportingMd(true)
    try {
      const path = await save({
        defaultPath: `${safeBaseName}.md`,
        filters: [{ name: 'Markdown', extensions: ['md'] }],
      })
      if (!path) return
      await invoke('memory_annual_letter_export_markdown', { id: letter.id, path })
      flashFeedback('ok', t('memory.letter.exportedMarkdown'))
    } catch (error) {
      flashFeedback('err', t('memory.letter.exportFailed', { error: String(error) }))
    } finally {
      setExportingMd(false)
    }
  }

  return (
    <Modal
      labelledBy="annual-letter-share-modal-title"
      dismissOnBackdrop
      onClose={closeShareModal}
    >
      <div className="flex max-h-[90vh] w-full max-w-[940px] flex-col overflow-hidden rounded-2xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
        {/* Header */}
        <div className="flex items-center justify-between border-b border-[var(--app-stroke)] px-5 py-3.5">
          <div>
            <h2 id="annual-letter-share-modal-title" className="text-sm font-semibold text-[var(--app-text)]">
              {t('memory.letter.shareModalTitle', { year: letter.year })}
            </h2>
            <p className="text-xs text-[var(--app-secondary)]">
              {t('memory.letter.shareModalSubtitle')}
            </p>
          </div>
          <button
            type="button"
            onClick={closeShareModal}
            aria-label={t('common.close')}
            className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
          >
            <X size={16} />
          </button>
        </div>

        {/* Body */}
        <div className="grid min-h-0 flex-1 grid-cols-1 overflow-y-auto md:grid-cols-[1fr_290px]">
          {/* Live Poster Preview */}
          <div className="flex flex-col items-center justify-start overflow-y-auto bg-[var(--app-bg)] p-5 md:max-h-[78vh]">
            <div className="relative w-full max-w-[440px] overflow-hidden rounded-xl border border-[var(--app-stroke)] shadow-md">
              <canvas
                ref={canvasRef}
                className="block h-auto w-full"
                aria-label={t('memory.letter.sharePreviewAlt', { year: letter.year })}
              />
              {rendering && (
                <div className="absolute inset-0 flex items-center justify-center bg-black/15 backdrop-blur-[1px]">
                  <Loader2 size={22} className="animate-spin text-white" />
                </div>
              )}
            </div>
          </div>

          {/* Controls Sidebar */}
          <div className="flex flex-col gap-5 border-t border-[var(--app-stroke)] p-5 md:border-l md:border-t-0">
            <div className="space-y-2.5">
              <p className="text-xs font-semibold text-[var(--app-text)]">
                {t('memory.letter.posterThemeLabel')}
              </p>
              <div className="grid grid-cols-1 gap-2">
                {POSTER_THEMES.map((item) => {
                  const active = posterTheme === item.id
                  return (
                    <button
                      key={item.id}
                      type="button"
                      onClick={() => setPosterTheme(item.id)}
                      className={`flex items-center gap-3 rounded-lg border px-3 py-2 text-left text-xs transition-colors ${
                        active
                          ? 'border-[var(--app-accent)] bg-[var(--app-accent-soft)] font-semibold text-[var(--app-text)]'
                          : 'border-[var(--app-control-stroke)] text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]'
                      }`}
                    >
                      <span
                        aria-hidden="true"
                        className="h-5 w-5 shrink-0 rounded-full border"
                        style={{ backgroundColor: item.swatch, borderColor: item.border }}
                      />
                      <span>{t(`memory.letter.posterTheme_${item.id}`)}</span>
                      {active && <Check size={13} className="ml-auto text-[var(--app-accent)]" />}
                    </button>
                  )
                })}
              </div>
            </div>

            <div className="space-y-2.5">
              <p className="text-xs font-semibold text-[var(--app-text)]">
                {t('memory.letter.posterFontLabel')}
              </p>
              <div
                role="group"
                aria-label={t('memory.letter.posterFontLabel')}
                className="grid grid-cols-3 gap-1 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-bg)] p-1 text-xs"
              >
                {([
                  { id: 'handwriting', label: t('memory.letter.fontHandwriting'), title: '杨任东竹石体' },
                  { id: 'serif', label: t('memory.letter.fontSerif') },
                  { id: 'sans', label: t('memory.letter.fontSans') },
                ] as const).map((item) => {
                  const active = fontMode === item.id
                  return (
                    <button
                      key={item.id}
                      type="button"
                      title={'title' in item ? item.title : undefined}
                      onClick={() => setFontMode(item.id)}
                      className={`rounded-md px-2 py-1.5 text-center transition-colors ${
                        active
                          ? 'bg-[var(--app-surface)] font-semibold text-[var(--app-text)] shadow-sm'
                          : 'text-[var(--app-secondary)] hover:text-[var(--app-text)]'
                      }`}
                    >
                      {item.label}
                    </button>
                  )
                })}
              </div>
            </div>

            <div className="space-y-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-bg)] p-3 text-xs tabular-nums text-[var(--app-secondary)]">
              <p>
                {t('memory.letter.shareLengthReadout', { count: unitCount })}
              </p>
              {metrics && (
                <p>
                  {t('memory.letter.sharePixelReadout', {
                    width: metrics.width,
                    height: metrics.height,
                  })}
                </p>
              )}
              <p className="pt-1 text-[11px]">
                easysi.si · github.com/Zafer-Liu/hivedock
              </p>
            </div>

            <div className="mt-auto space-y-2">
              <button
                type="button"
                disabled={savingPng || rendering}
                onClick={() => void handleSavePng()}
                className="inline-flex w-full items-center justify-center gap-2 rounded-lg px-4 py-2.5 text-sm font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-50"
                style={{ backgroundColor: 'var(--letter-seal)' }}
              >
                {savingPng ? <Loader2 size={15} className="animate-spin" /> : <ImageDown size={15} />}
                {savingPng ? t('memory.letter.exportingPng') : t('memory.letter.saveHighResPng')}
              </button>

              <button
                type="button"
                disabled={copyingImg || rendering}
                onClick={() => void handleCopyImage()}
                className="inline-flex w-full items-center justify-center gap-2 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-4 py-2 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                {copyingImg ? <Loader2 size={13} className="animate-spin" /> : <Copy size={13} />}
                {t('memory.letter.copyImage')}
              </button>

              <button
                type="button"
                disabled={exportingMd}
                onClick={() => void handleExportMd()}
                className="inline-flex w-full items-center justify-center gap-2 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-4 py-2 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                {exportingMd ? <Loader2 size={13} className="animate-spin" /> : <Download size={13} />}
                {t('memory.letter.exportMarkdown')}
              </button>

              {feedback && (
                <p
                  role="status"
                  className={`rounded-md px-2.5 py-1.5 text-center text-xs ${
                    feedback.kind === 'ok'
                      ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/30 dark:text-emerald-300'
                      : 'bg-red-50 text-red-700 dark:bg-red-950/30 dark:text-red-300'
                  }`}
                >
                  {feedback.text}
                </p>
              )}
            </div>
          </div>
        </div>
      </div>
    </Modal>
  )
}
