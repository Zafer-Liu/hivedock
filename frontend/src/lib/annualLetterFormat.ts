import type { AnnualLetterRecord, LetterPosterTheme } from '../types/annualLetter.ts'

export interface LetterInlineSpan {
  kind: 'normal' | 'bold' | 'italic' | 'code'
  text: string
}

export type LetterBlock =
  | { kind: 'heading'; level: number; spans: LetterInlineSpan[] }
  | { kind: 'paragraph'; spans: LetterInlineSpan[] }
  | { kind: 'blockquote'; spans: LetterInlineSpan[] }
  | { kind: 'listItem'; marker: string; spans: LetterInlineSpan[] }
  | { kind: 'divider' }

const EN_MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']

export function letterReadingStats(content: string): { units: number; minutes: number } {
  const plain = content
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/[#>*_`~-]/g, ' ')
    .trim()
  if (!plain) return { units: 0, minutes: 1 }
  const cjkChars = (plain.match(/[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]/g) ?? []).length
  const latinWords = (plain
    .replace(/[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]/g, ' ')
    .match(/[A-Za-z0-9]+(?:['’-][A-Za-z0-9]+)*/g) ?? []).length
  const units = cjkChars + latinWords
  const minutes = Math.max(1, Math.round(units / 320))
  return { units, minutes }
}

export function formatMonthSpan(months: number[], locale: string): string {
  const sorted = [...new Set(months.filter((m) => Number.isInteger(m) && m >= 1 && m <= 12))].sort((a, b) => a - b)
  const isZh = locale.toLowerCase().startsWith('zh')
  if (sorted.length === 0) return isZh ? '暂无月份留痕' : 'No monthly span'
  const first = sorted[0]
  const last = sorted[sorted.length - 1]
  if (sorted.length === 1) {
    return isZh ? `${first}月` : EN_MONTHS[first - 1]
  }
  return isZh
    ? `${first}月–${last}月（覆盖 ${sorted.length} 个月）`
    : `${EN_MONTHS[first - 1]}–${EN_MONTHS[last - 1]} (${sorted.length} active months)`
}

export function buildLetterMarkdown(
  letter: AnnualLetterRecord,
  labels: { yearLabel: string; writtenAt: string; modelLabel: string; memorySpan: string },
): string {
  const meta = `> ${labels.yearLabel} · ${labels.writtenAt} · ${labels.modelLabel} · ${labels.memorySpan}`
  const body = letter.content.trim()
  if (body.startsWith('# ')) {
    const newlineIndex = body.indexOf('\n')
    if (newlineIndex !== -1) {
      return `${body.slice(0, newlineIndex).trim()}\n\n${meta}\n\n---\n\n${body.slice(newlineIndex + 1).trim()}\n`
    }
  }
  return `# ${letter.title}\n\n${meta}\n\n---\n\n${body}\n`
}

function parseInlineSpans(input: string): LetterInlineSpan[] {
  const spans: LetterInlineSpan[] = []
  const pattern = /(\*\*[^*]+\*\*|\*[^*\n]+\*|`[^`\n]+`)/g
  let lastIndex = 0
  let match: RegExpExecArray | null
  while ((match = pattern.exec(input)) !== null) {
    if (match.index > lastIndex) {
      spans.push({ kind: 'normal', text: input.slice(lastIndex, match.index) })
    }
    const token = match[0]
    if (token.startsWith('**') && token.endsWith('**')) {
      spans.push({ kind: 'bold', text: token.slice(2, -2) })
    } else if (token.startsWith('*') && token.endsWith('*')) {
      spans.push({ kind: 'italic', text: token.slice(1, -1) })
    } else if (token.startsWith('`') && token.endsWith('`')) {
      spans.push({ kind: 'code', text: token.slice(1, -1) })
    } else {
      spans.push({ kind: 'normal', text: token })
    }
    lastIndex = match.index + token.length
  }
  if (lastIndex < input.length) {
    spans.push({ kind: 'normal', text: input.slice(lastIndex) })
  }
  return spans.length > 0 ? spans : [{ kind: 'normal', text: input }]
}

export function parseLetterBlocks(content: string): LetterBlock[] {
  const lines = content.replace(/\r\n/g, '\n').split('\n')
  const blocks: LetterBlock[] = []
  let paragraphLines: string[] = []
  let quoteLines: string[] = []

  const flushParagraph = () => {
    if (paragraphLines.length === 0) return
    const text = paragraphLines.join('\n').trim()
    if (text) blocks.push({ kind: 'paragraph', spans: parseInlineSpans(text) })
    paragraphLines = []
  }

  const flushQuote = () => {
    if (quoteLines.length === 0) return
    const text = quoteLines.join('\n').trim()
    if (text) blocks.push({ kind: 'blockquote', spans: parseInlineSpans(text) })
    quoteLines = []
  }

  for (const rawLine of lines) {
    const trimmed = rawLine.trim()
    if (!trimmed) {
      flushParagraph()
      flushQuote()
      continue
    }
    if (/^(-{3,}|\*{3,}|_{3,})$/.test(trimmed)) {
      flushParagraph()
      flushQuote()
      blocks.push({ kind: 'divider' })
      continue
    }
    const headingMatch = trimmed.match(/^(#{1,4})\s+(.+)$/)
    if (headingMatch) {
      flushParagraph()
      flushQuote()
      blocks.push({
        kind: 'heading',
        level: headingMatch[1].length,
        spans: parseInlineSpans(headingMatch[2].trim()),
      })
      continue
    }
    if (trimmed.startsWith('>')) {
      flushParagraph()
      quoteLines.push(trimmed.replace(/^>\s?/, ''))
      continue
    }
    const bulletMatch = trimmed.match(/^([-*+])\s+(.+)$/)
    if (bulletMatch) {
      flushParagraph()
      flushQuote()
      blocks.push({ kind: 'listItem', marker: '•', spans: parseInlineSpans(bulletMatch[2].trim()) })
      continue
    }
    const orderedMatch = trimmed.match(/^(\d+\.)\s+(.+)$/)
    if (orderedMatch) {
      flushParagraph()
      flushQuote()
      blocks.push({ kind: 'listItem', marker: orderedMatch[1], spans: parseInlineSpans(orderedMatch[2].trim()) })
      continue
    }
    flushQuote()
    paragraphLines.push(trimmed)
  }

  flushParagraph()
  flushQuote()
  return blocks
}

export function selectActiveLetterId(
  letters: Pick<AnnualLetterRecord, 'id'>[],
  currentId: string | null,
): string | null {
  if (currentId && letters.some((letter) => letter.id === currentId)) return currentId
  return letters[0]?.id ?? null
}

export function defaultPosterThemeForAppTheme(appTheme: string): LetterPosterTheme {
  if (appTheme === 'hive-light') return 'beeswax'
  if (appTheme === 'dark' || appTheme === 'hive-dark') return 'midnight'
  return 'cream'
}

export function shouldShowAnnualInvite(input: {
  onboardingOpen: boolean
  year: number
  hasMemories: boolean
  letterCount: number
  alreadyInvited: boolean
  generating: boolean
}): boolean {
  if (input.onboardingOpen) return false
  if (input.generating) return false
  if (input.alreadyInvited) return false
  if (!Number.isInteger(input.year) || input.year < 2020) return false
  if (!input.hasMemories) return false
  return input.letterCount === 0
}

export function stripLeadingH1(content: string): string {
  const normalized = content.replace(/\r\n/g, '\n').trimStart()
  if (normalized.startsWith('# ')) {
    const newlineIdx = normalized.indexOf('\n')
    if (newlineIdx === -1) return ''
    return normalized.slice(newlineIdx + 1).replace(/^\s+/, '')
  }
  return normalized
}

export function formatWarmDate(iso: string, locale: string): string {
  const match = iso.trim().match(/^(\d{4})-(\d{2})-(\d{2})/)
  const isZh = locale.toLowerCase().startsWith('zh')
  if (match) {
    const year = Number(match[1])
    const month = Number(match[2])
    const day = Number(match[3])
    if (isZh) return `${year} 年 ${month} 月 ${day} 日`
    return `${EN_MONTHS[Math.max(0, Math.min(11, month - 1))]} ${day}, ${year}`
  }
  return iso.slice(0, 10)
}

export function letterNonPunctuationCount(content: string, locale: string): number {
  const isZh = locale.toLowerCase().startsWith('zh')
  if (isZh) {
    let total = 0
    let inAsciiWord = false
    for (const ch of content) {
      if (/[\u4e00-\u9fff\u3400-\u4dbf]/.test(ch)) {
        if (inAsciiWord) {
          total += 1
          inAsciiWord = false
        }
        total += 1
      } else if (/[A-Za-z0-9]/.test(ch)) {
        inAsciiWord = true
      } else if (inAsciiWord) {
        total += 1
        inAsciiWord = false
      }
    }
    if (inAsciiWord) total += 1
    return total
  }
  return (content.match(/[A-Za-z0-9]+(?:['’-][A-Za-z0-9]+)*/g) ?? []).length
}

export type AnnualLetterReadiness =
  | 'ready'
  | 'need_model'
  | 'need_agent'
  | 'need_agent_and_organize'
  | 'need_organize'
  | 'need_scan'

export function resolveAnnualLetterReadiness(input: {
  hasMemories: boolean
  hasProvider: boolean
  connectedAgentCount: number
  sessionCount: number
  pendingSessionCount: number
}): AnnualLetterReadiness {
  if (input.hasMemories) {
    return input.hasProvider ? 'ready' : 'need_model'
  }
  const hasLedgerSessions = input.pendingSessionCount > 0 || input.sessionCount > 0
  if (input.connectedAgentCount === 0) {
    return hasLedgerSessions ? 'need_agent_and_organize' : 'need_agent'
  }
  if (hasLedgerSessions) {
    return 'need_organize'
  }
  return 'need_scan'
}
