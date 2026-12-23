import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { Check, Copy, ImageDown, X } from 'lucide-react'
import logoUrl from '../../assets/logo.png'
import { Modal } from '../../components/Modal'
import {
  buildLetterMarkdown,
  formatWarmDate,
  stripLeadingH1,
} from '../../lib/annualLetterFormat'
import { useAnnualLetterStore } from '../../store/annualLetterStore'

export function AnnualLetterReadModal() {
  const { t, i18n } = useTranslation()
  const letter = useAnnualLetterStore((s) => s.readingLetter)
  const overview = useAnnualLetterStore((s) => s.overview)
  const closeReadingModal = useAnnualLetterStore((s) => s.closeReadingModal)
  const openShareModal = useAnnualLetterStore((s) => s.openShareModal)
  const fontMode = useAnnualLetterStore((s) => s.fontMode)
  const changeFont = useAnnualLetterStore((s) => s.setFontMode)
  const [copied, setCopied] = useState(false)

  if (!letter) return null

  const days = letter.evidence_summary.active_days_count || overview?.active_days_count || 0
  const warmDate = formatWarmDate(letter.created_at, i18n.language)
  const bodyMarkdown = stripLeadingH1(letter.content)

  const handleCopy = async () => {
    try {
      const md = buildLetterMarkdown(letter, {
        yearLabel: `${letter.year}`,
        writtenAt: t('memory.letter.writtenOnWarm', { date: warmDate }),
        modelLabel: t('memory.letter.posterSignName'),
        memorySpan: days > 0 ? t('memory.letter.journeyDays', { days }) : `${letter.year}`,
      })
      await navigator.clipboard.writeText(md)
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1800)
    } catch {
      // Clipboard may be unavailable in restricted contexts.
    }
  }

  return (
    <Modal
      labelledBy="annual-letter-read-modal-title"
      dismissOnBackdrop
      onClose={closeReadingModal}
    >
      <div className="letter-sheet relative flex max-h-[90vh] w-full max-w-[820px] flex-col overflow-hidden p-0" data-font={fontMode}>
        {/* Clean top bar */}
        <div
          className="relative z-10 flex flex-wrap items-center gap-2 border-b px-6 py-3"
          style={{ borderColor: 'var(--letter-paper-edge)' }}
        >
          <div className="flex items-center gap-2">
            <img src={logoUrl} alt="" className="h-5 w-5 object-contain" />
            <span
              id="annual-letter-read-modal-title"
              className="text-xs font-semibold"
              style={{ color: 'var(--letter-ink)' }}
            >
              {t('memory.letter.posterHeaderStamp', { year: letter.year })}
            </span>
          </div>

          <div
            role="group"
            aria-label={t('memory.letter.fontToggleLabel')}
            className="ml-2 inline-flex rounded-md border p-0.5 text-xs"
            style={{ borderColor: 'var(--letter-paper-edge)' }}
          >
            <button
              type="button"
              title="杨任东竹石体"
              onClick={() => changeFont('handwriting')}
              className={`rounded px-2 py-0.5 ${fontMode === 'handwriting' ? 'font-semibold' : ''}`}
              style={{
                background: fontMode === 'handwriting' ? 'var(--letter-quote-bg)' : 'transparent',
                color: fontMode === 'handwriting' ? 'var(--letter-ink)' : 'var(--letter-ink-muted)',
              }}
            >
              {t('memory.letter.fontHandwriting')}
            </button>
            <button
              type="button"
              onClick={() => changeFont('serif')}
              className={`rounded px-2 py-0.5 ${fontMode === 'serif' ? 'font-semibold' : ''}`}
              style={{
                background: fontMode === 'serif' ? 'var(--letter-quote-bg)' : 'transparent',
                color: fontMode === 'serif' ? 'var(--letter-ink)' : 'var(--letter-ink-muted)',
              }}
            >
              {t('memory.letter.fontSerif')}
            </button>
            <button
              type="button"
              onClick={() => changeFont('sans')}
              className={`rounded px-2 py-0.5 ${fontMode === 'sans' ? 'font-semibold' : ''}`}
              style={{
                background: fontMode === 'sans' ? 'var(--letter-quote-bg)' : 'transparent',
                color: fontMode === 'sans' ? 'var(--letter-ink)' : 'var(--letter-ink-muted)',
              }}
            >
              {t('memory.letter.fontSans')}
            </button>
          </div>

          <div className="ml-auto flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => void handleCopy()}
              className="inline-flex items-center gap-1 rounded-md border px-2.5 py-1 text-xs font-medium hover:bg-[var(--letter-quote-bg)]"
              style={{ borderColor: 'var(--letter-paper-edge)', color: 'var(--letter-ink)' }}
            >
              {copied ? <Check size={13} className="text-emerald-600 dark:text-emerald-400" /> : <Copy size={13} />}
              {copied ? t('memory.letter.copiedShort') : t('memory.letter.copyText')}
            </button>
            <button
              type="button"
              onClick={() => {
                const target = letter
                closeReadingModal()
                openShareModal(target)
              }}
              className="inline-flex items-center gap-1 rounded-md px-3 py-1 text-xs font-semibold text-white transition-opacity hover:opacity-90"
              style={{ backgroundColor: 'var(--letter-seal)' }}
            >
              <ImageDown size={13} />
              {t('memory.letter.sharePoster')}
            </button>
            <button
              type="button"
              onClick={closeReadingModal}
              aria-label={t('common.close')}
              className="ml-1 inline-flex h-7 w-7 items-center justify-center rounded-md hover:bg-[var(--letter-quote-bg)]"
              style={{ color: 'var(--letter-ink-muted)' }}
            >
              <X size={15} />
            </button>
          </div>
        </div>

        {/* Scrollable heirloom prose */}
        <div className="relative z-10 overflow-y-auto px-7 py-10 sm:px-16">
          <header className="mb-10 flex flex-col items-center text-center">
            <div className="letter-letterhead-rule mb-4">
              <div className="letter-medallion h-12 w-12">
                <img src={logoUrl} alt="HiveDock" className="h-7 w-7 object-contain" />
              </div>
            </div>
            <h2 className="letter-title max-w-[540px]">{letter.title}</h2>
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
            <ReactMarkdown remarkPlugins={[remarkGfm]}>{bodyMarkdown}</ReactMarkdown>
          </div>

          <footer className="letter-signoff mx-auto max-w-[620px]">
            <p className="text-[15px] font-semibold" style={{ color: 'var(--letter-ink)' }}>
              —— {t('memory.letter.posterSignName')}
            </p>
            <p className="mt-1 text-xs tabular-nums" style={{ color: 'var(--letter-ink-muted)' }}>
              {t('memory.letter.writtenOnWarm', { date: warmDate })}
            </p>
          </footer>
        </div>
      </div>
    </Modal>
  )
}
