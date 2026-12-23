import logoUrl from '../../assets/logo.png'
import type { AnnualLetterRecord, LetterFontMode, LetterPosterTheme } from '../../types/annualLetter'
import { parseLetterBlocks, type LetterInlineSpan } from '../../lib/annualLetterFormat'

interface PosterPalette {
  backdrop: string
  paper: string
  paperGlow: string
  border: string
  innerBorder: string
  ink: string
  muted: string
  accent: string
  accentSoft: string
  quoteBg: string
  footerBg: string
  badgeBg: string
  badgeBorder: string
  codeBg: string
}

export const POSTER_PALETTES: Record<LetterPosterTheme, PosterPalette> = {
  beeswax: {
    backdrop: '#EFE3C8',
    paper: '#FCF7EA',
    paperGlow: 'rgba(235, 179, 71, 0.14)',
    border: '#DEC289',
    innerBorder: '#EAD6AC',
    ink: '#2A1E0F',
    muted: '#7B6342',
    accent: '#B45309',
    accentSoft: 'rgba(180, 83, 9, 0.09)',
    quoteBg: '#F6EBD0',
    footerBg: '#F5E8C8',
    badgeBg: '#FFFDF7',
    badgeBorder: '#D9B675',
    codeBg: '#EFE0BE',
  },
  cream: {
    backdrop: '#EAE3D6',
    paper: '#FCF9F2',
    paperGlow: 'rgba(196, 152, 92, 0.10)',
    border: '#DDD1BD',
    innerBorder: '#EAE1D1',
    ink: '#262019',
    muted: '#756859',
    accent: '#9A5B13',
    accentSoft: 'rgba(154, 91, 19, 0.08)',
    quoteBg: '#F4EDE0',
    footerBg: '#F2EADE',
    badgeBg: '#FFFFFF',
    badgeBorder: '#DACCB6',
    codeBg: '#EFE8DA',
  },
  midnight: {
    backdrop: '#0D0B08',
    paper: '#17130E',
    paperGlow: 'rgba(245, 184, 61, 0.11)',
    border: '#443522',
    innerBorder: '#2E2417',
    ink: '#F3ECE2',
    muted: '#AD9B83',
    accent: '#F5B83D',
    accentSoft: 'rgba(245, 184, 61, 0.12)',
    quoteBg: '#221C14',
    footerBg: '#1F1912',
    badgeBg: '#282017',
    badgeBorder: '#4F3D26',
    codeBg: '#272119',
  },
}

const NO_LINE_START = new Set([
  '，', '。', '！', '？', '；', '：', '、', '）', '》', '」', '』', '”', '’', '…', '—',
  ',', '.', '!', '?', ';', ':', ')', ']', '}',
])

const HANDWRITING_FONT = '"YangRenDongZhuShi", "Kaiti SC", "STKaiti", "KaiTi", "Source Han Serif SC", "Noto Serif SC", Georgia, serif'
const SERIF_FONT = '"Source Han Serif SC", "Noto Serif SC", "Songti SC", "STSong", "SimSun", Georgia, serif'
const SANS_FONT = '"Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", system-ui, sans-serif'
const MONO_FONT = '"Cascadia Code", "Cascadia Mono", Consolas, monospace'

async function ensurePosterFontReady(mode: LetterFontMode): Promise<void> {
  if (mode !== 'handwriting' || typeof document === 'undefined' || !document.fonts) return
  try {
    await Promise.all([
      document.fonts.load('400 21.5px "YangRenDongZhuShi"'),
      document.fonts.load('400 35px "YangRenDongZhuShi"'),
    ])
    await document.fonts.ready
  } catch {
    // Fall back to system Kai/Serif if the font API or webfont is unavailable.
  }
}

const BRAND_SITE = 'easysi.si'
const BRAND_REPO = 'github.com/Zafer-Liu/hivedock'

let cachedLogoPromise: Promise<HTMLImageElement | null> | null = null

function loadBrandLogo(): Promise<HTMLImageElement | null> {
  if (!cachedLogoPromise) {
    cachedLogoPromise = new Promise((resolve) => {
      const img = new Image()
      img.onload = () => resolve(img)
      img.onerror = () => {
        cachedLogoPromise = null
        resolve(null)
      }
      img.src = logoUrl
    })
  }
  return cachedLogoPromise
}

interface StyledToken {
  text: string
  kind: LetterInlineSpan['kind']
}

interface PositionedToken extends StyledToken {
  width: number
}

function tokenizeSpans(spans: LetterInlineSpan[]): StyledToken[] {
  const tokens: StyledToken[] = []
  for (const span of spans) {
    const parts = span.text.split(/(\n)/)
    for (const part of parts) {
      if (!part) continue
      if (part === '\n') {
        tokens.push({ text: '\n', kind: span.kind })
        continue
      }
      // Split CJK chars individually and allow breaking Latin identifiers after '-' or '/' so lines stay balanced.
      const regex = /[\u4e00-\u9fff\u3000-\u303f\uff00-\uffef\u3040-\u30ff\uac00-\ud7af]|[A-Za-z0-9]+(?:['’][A-Za-z0-9]+)*[-/]?|\s+|./g
      let match: RegExpExecArray | null
      while ((match = regex.exec(part)) !== null) {
        tokens.push({ text: match[0], kind: span.kind })
      }
    }
  }
  return tokens
}

function fontFor(kind: LetterInlineSpan['kind'], size: number, boldDefault = false, family = SERIF_FONT): string {
  if (kind === 'code') return `400 ${Math.round(size * 0.88)}px ${MONO_FONT}`
  const weight = kind === 'bold' || boldDefault ? 700 : 400
  const style = kind === 'italic' ? 'italic ' : ''
  return `${style}${weight} ${size}px ${family}`
}

function wrapStyledSpans(
  ctx: CanvasRenderingContext2D,
  spans: LetterInlineSpan[],
  maxWidth: number,
  fontSize: number,
  boldDefault = false,
  family = SERIF_FONT,
): PositionedToken[][] {
  const tokens = tokenizeSpans(spans)
  const lines: PositionedToken[][] = []
  let line: PositionedToken[] = []
  let lineWidth = 0

  const pushLine = () => {
    while (line.length > 0 && /^\s+$/.test(line[line.length - 1].text)) {
      line.pop()
    }
    lines.push(line)
    line = []
    lineWidth = 0
  }

  for (const token of tokens) {
    if (token.text === '\n') {
      pushLine()
      continue
    }
    if (/^\s+$/.test(token.text) && line.length === 0) {
      continue
    }
    ctx.font = fontFor(token.kind, fontSize, boldDefault, family)
    const width = ctx.measureText(token.text).width
    if (line.length > 0 && lineWidth + width > maxWidth && !NO_LINE_START.has(token.text)) {
      pushLine()
      if (/^\s+$/.test(token.text)) continue
    }
    if (width > maxWidth && line.length === 0 && token.text.length > 1) {
      for (const ch of token.text) {
        const chW = ctx.measureText(ch).width
        if (line.length > 0 && lineWidth + chW > maxWidth) {
          pushLine()
        }
        line.push({ text: ch, kind: token.kind, width: chW })
        lineWidth += chW
      }
      continue
    }
    line.push({ text: token.text, kind: token.kind, width })
    lineWidth += width
  }
  if (line.length > 0) {
    pushLine()
  }
  return lines.length > 0 ? lines : [[]]
}

function drawRoundRect(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number) {
  ctx.beginPath()
  ctx.moveTo(x + r, y)
  ctx.arcTo(x + w, y, x + w, y + h, r)
  ctx.arcTo(x + w, y + h, x, y + h, r)
  ctx.arcTo(x, y + h, x, y, r)
  ctx.arcTo(x, y, x + w, y, r)
  ctx.closePath()
}

function drawDiamond(ctx: CanvasRenderingContext2D, cx: number, cy: number, r: number, color: string) {
  ctx.save()
  ctx.fillStyle = color
  ctx.beginPath()
  ctx.moveTo(cx, cy - r)
  ctx.lineTo(cx + r, cy)
  ctx.lineTo(cx, cy + r)
  ctx.lineTo(cx - r, cy)
  ctx.closePath()
  ctx.fill()
  ctx.restore()
}

interface LayoutItem {
  kind: 'spacer' | 'divider' | 'heading' | 'paragraph' | 'blockquote' | 'listItem'
  height: number
  boxH?: number
  lines?: PositionedToken[][]
  fontSize?: number
  lineHeight?: number
  boldDefault?: boolean
  marker?: string
}

export interface ExportPosterOptions {
  theme: LetterPosterTheme
  fontMode?: LetterFontMode
  locale: string
  headerStamp: string
  subtitle: string
  signName: string
  signDate: string
  brandTagline: string
  brandFootnote: string
}

export interface RenderedPosterMetrics {
  width: number
  height: number
  logicalHeight: number
  dpr: number
}

export async function renderLetterPosterToCanvas(
  canvas: HTMLCanvasElement,
  letter: AnnualLetterRecord,
  options: ExportPosterOptions,
): Promise<RenderedPosterMetrics> {
  const fontMode: LetterFontMode = options.fontMode ?? 'handwriting'
  const isHandwriting = fontMode === 'handwriting'
  const letterFont = fontMode === 'sans'
    ? SANS_FONT
    : fontMode === 'serif'
      ? SERIF_FONT
      : HANDWRITING_FONT

  const [logoImg] = await Promise.all([
    loadBrandLogo(),
    ensurePosterFontReady(fontMode),
  ])
  const pal = POSTER_PALETTES[options.theme]
  const isZh = options.locale.toLowerCase().startsWith('zh')

  const W = 960
  const outerPad = 36
  const cardX = outerPad
  const cardY = outerPad
  const cardW = W - outerPad * 2
  const padX = 76
  const contentX = cardX + padX
  const contentW = cardW - padX * 2

  const measureCanvas = document.createElement('canvas')
  measureCanvas.width = 4
  measureCanvas.height = 4
  const mctx = measureCanvas.getContext('2d')
  if (!mctx) throw new Error('Canvas 2D context unavailable')

  const blocks = parseLetterBlocks(letter.content)
  const firstBlock = blocks[0]
  const effectiveBlocks = firstBlock && firstBlock.kind === 'heading' && firstBlock.level === 1
    ? blocks.slice(1)
    : blocks

  const bodySize = isZh ? (isHandwriting ? 21.5 : 20.5) : 19.5
  const bodyLh = isZh ? (isHandwriting ? 42 : 40) : 35
  const titleLines = wrapStyledSpans(
    mctx,
    [{ kind: isHandwriting ? 'normal' : 'bold', text: letter.title }],
    contentW - 20,
    35,
    !isHandwriting,
    letterFont,
  )
  const titleLh = 52

  const laid: LayoutItem[] = []
  let bodyH = 0

  for (const blk of effectiveBlocks) {
    if (blk.kind === 'divider') {
      laid.push({ kind: 'divider', height: 38 })
      bodyH += 38
    } else if (blk.kind === 'heading') {
      const fs = blk.level <= 2 ? 23 : 20
      const lh = blk.level <= 2 ? 36 : 32
      const lines = wrapStyledSpans(mctx, blk.spans, contentW, fs, !isHandwriting, letterFont)
      const h = lines.length * lh + 16
      laid.push({ kind: 'spacer', height: 10 })
      bodyH += 10
      laid.push({ kind: 'heading', height: h, lines, fontSize: fs, lineHeight: lh, boldDefault: !isHandwriting })
      bodyH += h
    } else if (blk.kind === 'blockquote') {
      const fs = bodySize - 1
      const lh = bodyLh - 2
      const lines = wrapStyledSpans(mctx, blk.spans, contentW - 84, fs, false, letterFont)
      const boxH = lines.length * lh + 40
      laid.push({ kind: 'blockquote', height: boxH + 28, boxH, lines, fontSize: fs, lineHeight: lh })
      bodyH += boxH + 28
    } else if (blk.kind === 'listItem') {
      const lines = wrapStyledSpans(mctx, blk.spans, contentW - 32, bodySize, false, letterFont)
      const h = lines.length * bodyLh + 10
      laid.push({ kind: 'listItem', height: h, lines, fontSize: bodySize, lineHeight: bodyLh, marker: blk.marker })
      bodyH += h
    } else {
      const lines = wrapStyledSpans(mctx, blk.spans, contentW, bodySize, false, letterFont)
      const h = lines.length * bodyLh + 22
      laid.push({ kind: 'paragraph', height: h, lines, fontSize: bodySize, lineHeight: bodyLh })
      bodyH += h
    }
  }

  const headerH = 262 + titleLines.length * titleLh
  const signoffH = 92
  const footerCardH = 142
  const cardH = headerH + bodyH + signoffH + footerCardH + 34
  const logicalHeight = cardH + outerPad * 2

  // Stay below WebView2 / Chromium max texture height (16384px).
  let dpr = 2
  if (logicalHeight * dpr > 14_000) dpr = 1.5
  if (logicalHeight * dpr > 14_000) dpr = 1

  canvas.width = Math.round(W * dpr)
  canvas.height = Math.round(logicalHeight * dpr)
  const ctx = canvas.getContext('2d')
  if (!ctx) throw new Error('Canvas 2D context unavailable')
  ctx.scale(dpr, dpr)

  // 1. Soft backdrop
  ctx.fillStyle = pal.backdrop
  ctx.fillRect(0, 0, W, logicalHeight)

  // 2. Main stationery sheet
  ctx.save()
  drawRoundRect(ctx, cardX, cardY, cardW, cardH, 16)
  ctx.fillStyle = pal.paper
  ctx.fill()
  ctx.strokeStyle = pal.border
  ctx.lineWidth = 1.5
  ctx.stroke()
  ctx.restore()

  // Subtle warm radial glow behind crest
  ctx.save()
  const grad = ctx.createRadialGradient(W / 2, cardY + 115, 20, W / 2, cardY + 115, 320)
  grad.addColorStop(0, pal.paperGlow)
  grad.addColorStop(1, 'rgba(0,0,0,0)')
  drawRoundRect(ctx, cardX, cardY, cardW, cardH, 16)
  ctx.clip()
  ctx.fillStyle = grad
  ctx.fillRect(cardX, cardY, cardW, 420)
  ctx.restore()

  // Inner hairline frame + corner diamonds
  ctx.save()
  drawRoundRect(ctx, cardX + 16, cardY + 16, cardW - 32, cardH - 32, 10)
  ctx.strokeStyle = pal.innerBorder
  ctx.lineWidth = 1
  ctx.stroke()
  drawDiamond(ctx, cardX + 16, cardY + 16, 4.5, pal.border)
  drawDiamond(ctx, cardX + cardW - 16, cardY + 16, 4.5, pal.border)
  drawDiamond(ctx, cardX + 16, cardY + cardH - 16, 4.5, pal.border)
  drawDiamond(ctx, cardX + cardW - 16, cardY + cardH - 16, 4.5, pal.border)
  ctx.restore()

  // 3. Top Logo Medallion + Flanked Rule
  const crestY = cardY + 86
  ctx.strokeStyle = pal.border
  ctx.lineWidth = 1
  ctx.beginPath()
  ctx.moveTo(contentX + 60, crestY)
  ctx.lineTo(W / 2 - 58, crestY)
  ctx.moveTo(W / 2 + 58, crestY)
  ctx.lineTo(contentX + contentW - 60, crestY)
  ctx.stroke()

  ctx.save()
  ctx.beginPath()
  ctx.arc(W / 2, crestY, 36, 0, Math.PI * 2)
  ctx.fillStyle = pal.badgeBg
  ctx.fill()
  ctx.strokeStyle = pal.badgeBorder
  ctx.lineWidth = 1.5
  ctx.stroke()
  ctx.restore()

  if (logoImg) {
    ctx.drawImage(logoImg, W / 2 - 23, crestY - 23, 46, 46)
  }

  // Header stamp
  ctx.textAlign = 'center'
  ctx.textBaseline = 'top'
  ctx.fillStyle = pal.accent
  ctx.font = `600 13px ${SANS_FONT}`
  ctx.fillText(options.headerStamp, W / 2, cardY + 140)

  // Editorial Title
  let y = cardY + 178
  ctx.textAlign = 'left'
  for (const line of titleLines) {
    const lw = line.reduce((s, t) => s + t.width, 0)
    let x = W / 2 - lw / 2
    for (const tok of line) {
      ctx.fillStyle = pal.ink
      ctx.font = fontFor(tok.kind, 35, !isHandwriting, letterFont)
      ctx.fillText(tok.text, x, y)
      x += tok.width
    }
    y += titleLh
  }

  // Subtitle
  ctx.textAlign = 'center'
  ctx.fillStyle = pal.muted
  ctx.font = `400 14px ${SANS_FONT}`
  ctx.fillText(options.subtitle, W / 2, y + 10)

  // Divider with diamond
  ctx.strokeStyle = pal.border
  ctx.lineWidth = 1
  ctx.beginPath()
  ctx.moveTo(W / 2 - 64, cardY + headerH - 28)
  ctx.lineTo(W / 2 + 64, cardY + headerH - 28)
  ctx.stroke()
  drawDiamond(ctx, W / 2, cardY + headerH - 28, 3.5, pal.accent)

  const drawLines = (
    lines: PositionedToken[][],
    startX: number,
    startY: number,
    fs: number,
    lh: number,
    lineMaxWidth: number,
    boldDefault = false,
    justify = false,
  ) => {
    let curY = startY
    for (let li = 0; li < lines.length; li++) {
      const line = lines[li]
      const isLastLine = li === lines.length - 1
      const totalWidth = line.reduce((sum, t) => sum + t.width, 0)
      const gapCount = line.length - 1
      let extraGap = 0
      if (
        justify &&
        !isLastLine &&
        gapCount >= 1 &&
        totalWidth >= lineMaxWidth * 0.55 &&
        totalWidth < lineMaxWidth * 0.995
      ) {
        const rawGap = (lineMaxWidth - totalWidth) / gapCount
        extraGap = Math.min(rawGap, fs * 0.45)
      }
      let curX = startX
      for (let ti = 0; ti < line.length; ti++) {
        const tok = line[ti]
        if (tok.kind === 'code') {
          ctx.fillStyle = pal.codeBg
          ctx.fillRect(curX - 2, curY - 2, tok.width + 4, fs + 6)
        }
        ctx.fillStyle = pal.ink
        ctx.font = fontFor(tok.kind, fs, boldDefault, letterFont)
        ctx.fillText(tok.text, curX, curY)
        curX += tok.width + (ti < gapCount ? extraGap : 0)
      }
      curY += lh
    }
  }

  // 4. Letter Body
  y = cardY + headerH + 6
  ctx.textAlign = 'left'
  for (const item of laid) {
    if (item.kind === 'spacer') {
      y += item.height
    } else if (item.kind === 'divider') {
      ctx.strokeStyle = pal.border
      ctx.lineWidth = 1
      ctx.beginPath()
      ctx.moveTo(contentX + contentW * 0.36, y + 18)
      ctx.lineTo(contentX + contentW * 0.64, y + 18)
      ctx.stroke()
      y += item.height
    } else if (item.kind === 'heading' && item.lines) {
      drawLines(item.lines, contentX, y, item.fontSize ?? 22, item.lineHeight ?? 34, contentW, !isHandwriting, false)
      y += item.height
    } else if (item.kind === 'blockquote' && item.lines) {
      const boxH = item.boxH ?? item.height - 28
      const top = y + 6
      ctx.save()
      drawRoundRect(ctx, contentX, top, contentW, boxH, 12)
      ctx.fillStyle = pal.quoteBg
      ctx.fill()
      ctx.strokeStyle = pal.border
      ctx.lineWidth = 1
      ctx.stroke()
      ctx.restore()
      ctx.save()
      ctx.fillStyle = pal.accent
      ctx.globalAlpha = 0.45
      ctx.font = '400 38px Georgia, serif'
      ctx.textBaseline = 'top'
      ctx.textAlign = 'left'
      ctx.fillText('“', contentX + 16, top + 10)
      ctx.textAlign = 'right'
      ctx.fillText('”', contentX + contentW - 16, top + boxH - 42)
      ctx.restore()
      drawLines(item.lines, contentX + 42, top + 20, item.fontSize ?? bodySize - 1, item.lineHeight ?? bodyLh - 2, contentW - 84, false, true)
      y += item.height
    } else if (item.kind === 'listItem' && item.lines) {
      ctx.fillStyle = pal.accent
      ctx.font = `${isHandwriting ? '400' : '600'} ${item.fontSize ?? bodySize}px ${letterFont}`
      ctx.fillText(item.marker ?? '•', contentX + 6, y)
      drawLines(item.lines, contentX + 30, y, item.fontSize ?? bodySize, item.lineHeight ?? bodyLh, contentW - 32, false, true)
      y += item.height
    } else if (item.lines) {
      drawLines(item.lines, contentX, y, item.fontSize ?? bodySize, item.lineHeight ?? bodyLh, contentW, false, true)
      y += item.height
    }
  }

  // 5. Warm Sign-off
  ctx.textAlign = 'right'
  ctx.fillStyle = pal.ink
  ctx.font = `${isHandwriting ? '400 19.5px' : '600 18px'} ${letterFont}`
  ctx.fillText(`—— ${options.signName}`, contentX + contentW, y + 12)
  ctx.fillStyle = pal.muted
  ctx.font = `400 13.5px ${SANS_FONT}`
  ctx.fillText(options.signDate, contentX + contentW, y + 42)

  // 6. Viral Brand Colophon Card (Real Logo + easysi.si + GitHub)
  const fcX = contentX - 18
  const fcW = contentW + 36
  const fcY = cardY + cardH - footerCardH - 34

  ctx.save()
  drawRoundRect(ctx, fcX, fcY, fcW, footerCardH, 14)
  ctx.fillStyle = pal.footerBg
  ctx.fill()
  ctx.strokeStyle = pal.border
  ctx.lineWidth = 1
  ctx.stroke()
  ctx.restore()

  const innerLeft = fcX + 28
  const innerRight = fcX + fcW - 28
  const midY = fcY + 54

  ctx.save()
  drawRoundRect(ctx, innerLeft, midY - 24, 48, 48, 12)
  ctx.fillStyle = pal.badgeBg
  ctx.fill()
  ctx.strokeStyle = pal.badgeBorder
  ctx.lineWidth = 1
  ctx.stroke()
  ctx.restore()
  if (logoImg) {
    ctx.drawImage(logoImg, innerLeft + 6, midY - 18, 36, 36)
  }

  ctx.textAlign = 'left'
  ctx.fillStyle = pal.ink
  ctx.font = `700 20px ${SANS_FONT}`
  ctx.fillText('HiveDock', innerLeft + 64, midY - 22)
  ctx.fillStyle = pal.muted
  ctx.font = `400 13.5px ${SANS_FONT}`
  ctx.fillText(options.brandTagline, innerLeft + 64, midY + 6)

  ctx.font = `700 16px ${SANS_FONT}`
  const siteW = ctx.measureText(BRAND_SITE).width
  const pillW = siteW + 34
  const pillH = 34
  const pillX = innerRight - pillW
  const pillY = midY - 22

  ctx.save()
  drawRoundRect(ctx, pillX, pillY, pillW, pillH, 17)
  ctx.fillStyle = pal.accentSoft
  ctx.fill()
  ctx.strokeStyle = pal.accent
  ctx.lineWidth = 1.2
  ctx.stroke()
  ctx.restore()

  ctx.textAlign = 'center'
  ctx.textBaseline = 'middle'
  ctx.fillStyle = pal.accent
  ctx.font = `700 15.5px ${SANS_FONT}`
  ctx.fillText(BRAND_SITE, pillX + pillW / 2, pillY + pillH / 2 + 0.5)

  ctx.textBaseline = 'top'
  ctx.textAlign = 'right'
  ctx.fillStyle = pal.muted
  ctx.font = `500 12.5px ${SANS_FONT}`
  ctx.fillText(BRAND_REPO, innerRight, midY + 19)

  ctx.strokeStyle = pal.border
  ctx.globalAlpha = 0.65
  ctx.beginPath()
  ctx.moveTo(innerLeft, fcY + footerCardH - 36)
  ctx.lineTo(innerRight, fcY + footerCardH - 36)
  ctx.stroke()
  ctx.globalAlpha = 1

  ctx.textAlign = 'center'
  ctx.fillStyle = pal.muted
  ctx.font = `400 12px ${SANS_FONT}`
  ctx.fillText(options.brandFootnote, W / 2, fcY + footerCardH - 25)

  return { width: canvas.width, height: canvas.height, logicalHeight, dpr }
}

export async function renderLetterPosterPngBlob(
  letter: AnnualLetterRecord,
  options: ExportPosterOptions,
): Promise<Blob> {
  const canvas = document.createElement('canvas')
  await renderLetterPosterToCanvas(canvas, letter, options)
  return await new Promise<Blob>((resolve, reject) => {
    canvas.toBlob((value) => {
      if (value) resolve(value)
      else reject(new Error('Failed to encode PNG poster'))
    }, 'image/png')
  })
}

export async function renderLetterPosterPng(
  letter: AnnualLetterRecord,
  options: ExportPosterOptions,
): Promise<Uint8Array> {
  const blob = await renderLetterPosterPngBlob(letter, options)
  return new Uint8Array(await blob.arrayBuffer())
}
