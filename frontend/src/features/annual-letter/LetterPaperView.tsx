import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { BookOpen, Check, Copy, ImageDown, Loader2, Trash2 } from 'lucide-react'
import logoUrl from '../../assets/logo.png'
import type { AnnualLetterRecord } from '../../types/annualLetter'
import {
  buildLetterMarkdown,
  formatWarmDate,
  stripLeadingH1,
} from '../../lib/annualLetterFormat'
import { Modal } from '../../components/Modal'
import { useAnnualLetterStore } from '../../store/annualLetterStore'

export function LetterPaperView({
  letter,
  fallbackDays = 0,
  onFlash,
}: {
  letter: AnnualLetterRecord
  fallbackDays?: number
  onFlash: (kind: 'ok' | 'err', text: string) => void
}) {
  const { t, i18n } = useTranslation()
  const openReadingModal = useAnnualLetterStore((s) => s.openReadingModal)
  const openShareModal = useAnnualLetterStore((s) => s.openShareModal)
  const deleteLetter = useAnnualLetterStore((s) => s.deleteLetter)
  const fontMode = useAnnualLetterStore((s) => s.fontMode)
  const changeFont = useAnnualLetterStore((s) => s.setFontMode)

  const [copied, setCopied] = useState(false)
  const [confirmDeleteOpen, setConfirmDeleteOpen] = useState(false)
  const [deleting, setDeleting] = useState(false)

  const days = letter.evidence_summary.active_days_count || fallbackDays
  const warmDate = formatWarmDate(letter.created_at, i18n.language)
  const bodyMarkdown = stripLeadingH1(letter.content)

  async function handleCopy() {
    try {
      const md = buildLetterMarkdown(letter, {
        yearLabel: `${letter.year}`,
        writtenAt: t('memory.letter.writtenOnWarm', { date: warmDate }),
        modelLabel: t('memory.letter.posterSignName'),
        memorySpan: days > 0 ? t('memory.letter.journeyDays', { days }) : `${letter.year}`,
      })
      await navigator.clipboard.writeText(md)
      setCopied(true)
      onFlash('ok', t('memory.letter.copiedMarkdown'))
      window.setTimeout(() => setCopied(false), 1800)
    } catch {
      onFlash('err', t('memory.letter.copyFailed'))
    }
  }

  async function handleConfirmDelete() {
    if (deleting) return
    setDeleting(true)
    const ok = await deleteLetter(letter.id)
    setDeleting(false)
    if (ok) {
      setConfirmDeleteOpen(false)
      onFlash('ok', t('memory.letter.deletedNotice'))
    }
  }

  const btnClass =
    'inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50'

  return (
    <div className="space-y-4 pb-8">
      {/* Unobtrusive action strip aligned to sheet width */}
      <div className="flex flex-wrap items-center gap-2">
        <div
          role="group"
          aria-label={t('memory.letter.fontToggleLabel')}
          className="inline-flex rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-0.5 text-xs"
        >
          <button
            type="button"
            title="杨任东竹石体"
            onClick={() => changeFont('handwriting')}
            className={`rounded-md px-2.5 py-1 ${fontMode === 'handwriting' ? 'bg-[var(--app-selected)] font-semibold text-[var(--app-text)]' : 'text-[var(--app-secondary)] hover:text-[var(--app-text)]'}`}
          >
            {t('memory.letter.fontHandwriting')}
          </button>
          <button
            type="button"
            onClick={() => changeFont('serif')}
            className={`rounded-md px-2.5 py-1 ${fontMode === 'serif' ? 'bg-[var(--app-selected)] font-semibold text-[var(--app-text)]' : 'text-[var(--app-secondary)] hover:text-[var(--app-text)]'}`}
          >
            {t('memory.letter.fontSerif')}
          </button>
          <button
            type="button"
            onClick={() => changeFont('sans')}
            className={`rounded-md px-2.5 py-1 ${fontMode === 'sans' ? 'bg-[var(--app-selected)] font-semibold text-[var(--app-text)]' : 'text-[var(--app-secondary)] hover:text-[var(--app-text)]'}`}
          >
            {t('memory.letter.fontSans')}
          </button>
        </div>

        <div className="ml-auto flex flex-wrap items-center gap-1.5">
          <button type="button" onClick={() => openReadingModal(letter)} className={btnClass}>
            <BookOpen size={13} />
            {t('memory.letter.readInModal')}
          </button>

          <button type="button" onClick={() => void handleCopy()} className={btnClass}>
            {copied ? <Check size={13} className="text-emerald-600 dark:text-emerald-400" /> : <Copy size={13} />}
            {t('memory.letter.copyText')}
          </button>

          <button
            type="button"
            onClick={() => openShareModal(letter)}
            className="inline-flex items-center gap-1.5 rounded-lg px-3.5 py-1.5 text-xs font-semibold text-white transition-opacity hover:opacity-90"
            style={{ backgroundColor: 'var(--letter-seal)' }}
          >
            <ImageDown size={13} />
            {t('memory.letter.sharePoster')}
          </button>

          <button
            type="button"
            onClick={() => setConfirmDeleteOpen(true)}
            aria-label={t('memory.letter.deleteAction')}
            title={t('memory.letter.deleteAction')}
            className="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-transparent text-[var(--app-secondary)] hover:border-red-200 hover:bg-red-50 hover:text-red-700 dark:hover:border-red-900/70 dark:hover:bg-red-950/30 dark:hover:text-red-300"
          >
            <Trash2 size={14} />
          </button>
        </div>
      </div>

      {/* Heirloom stationery sheet */}
      <article className="letter-sheet" data-font={fontMode}>
        <header className="mb-10 flex flex-col items-center text-center">
          <div className="letter-letterhead-rule mb-4">
            <div className="letter-medallion h-14 w-14">
              <img src={logoUrl} alt="HiveDock" className="h-8 w-8 object-contain" />
            </div>
          </div>

          <p
            className="text-xs font-semibold tracking-[0.16em] uppercase"
            style={{ color: 'var(--letter-seal)' }}
          >
            {t('memory.letter.posterHeaderStamp', { year: letter.year })}
          </p>

          <h1 className="letter-title mt-3 max-w-[540px]">{letter.title}</h1>

          {days > 0 && (
            <p className="mt-2.5 text-xs tabular-nums" style={{ color: 'var(--letter-ink-muted)' }}>
              {t('memory.letter.journeyDays', { days })}
            </p>
          )}

          <div className="letter-letterhead-rule mt-6 max-w-[160px]">
            <span className="letter-diamond" aria-hidden="true" />
          </div>
        </header>

        <div className="letter-prose mx-auto max-w-[620px]" data-font={fontMode}>
          <ReactMarkdown remarkPlugins={[remarkGfm]}>
            {bodyMarkdown}
          </ReactMarkdown>
        </div>

        <footer className="letter-signoff mx-auto max-w-[620px]">
          <p className="text-[15px] font-semibold" style={{ color: 'var(--letter-ink)' }}>
            —— {t('memory.letter.posterSignName')}
          </p>
          <p className="mt-1 text-xs tabular-nums" style={{ color: 'var(--letter-ink-muted)' }}>
            {t('memory.letter.writtenOnWarm', { date: warmDate })}
          </p>
        </footer>
      </article>

      {confirmDeleteOpen && (
        <Modal
          labelledBy="annual-letter-delete-title"
          busy={deleting}
          dismissOnBackdrop
          onClose={() => setConfirmDeleteOpen(false)}
        >
          <div className="w-full max-w-sm space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
            <div className="flex items-center gap-2">
              <Trash2 size={18} className="text-red-500" />
              <h3 id="annual-letter-delete-title" className="text-sm font-semibold text-[var(--app-text)]">
                {t('memory.letter.deleteTitle')}
              </h3>
            </div>
            <p className="text-sm leading-6 text-[var(--app-secondary)]">
              {t('memory.letter.deleteBody', { title: letter.title })}
            </p>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                disabled={deleting}
                onClick={() => setConfirmDeleteOpen(false)}
                className="rounded-md border border-[var(--app-control-stroke)] px-3 py-1.5 text-xs text-[var(--app-secondary)] hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                {t('common.cancel')}
              </button>
              <button
                type="button"
                disabled={deleting}
                onClick={() => void handleConfirmDelete()}
                className="inline-flex items-center gap-1 rounded-md bg-red-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-red-500 disabled:opacity-50"
              >
                {deleting ? <Loader2 size={13} className="animate-spin motion-reduce:animate-none" /> : <Trash2 size={13} />}
                {t('memory.letter.deleteAction')}
              </button>
            </div>
          </div>
        </Modal>
      )}
    </div>
  )
}
