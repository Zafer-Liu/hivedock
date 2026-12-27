import { memo, useCallback, useEffect, useImperativeHandle, useRef, type Ref } from 'react'
import { useTranslation } from 'react-i18next'
import type { GraphNode, GraphTopology, GraphViewportController } from './types'
import { resolveDomainCellColors } from './domainSurface'
import { HEX_CELL_DRAW_RADIUS, HEX_LATTICE_RADIUS } from './buildGraphTopology'
import { HexSwatch, HoneycombIcon } from './HoneycombIcon'

interface GraphCanvasViewportProps {
  active: boolean
  isDark: boolean
  themeKey?: string
  topology: GraphTopology
  selectedNodeId: string | null
  searchActive: boolean
  longTermOnly: boolean
  loading: boolean
  adjacencyMap: Map<string, Set<string>>
  showCrossSynapses: boolean
  onSelectNode: (nodeId: string | null) => void
  controllerRef?: Ref<GraphViewportController>
}

interface CanvasColors {
  surface: string
  layer: string
  ink: string
  muted: string
  accent: string
  stroke: string
  isHive: boolean
}

const SQRT3 = Math.sqrt(3)
const FONT_FAMILY = '"Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI", sans-serif'

// Precomputed flat-top hexagon unit vertex offsets (angles 0°, 60°, 120°, 180°, 240°, 300°).
const HEX_UNIT_X = [1, 0.5, -0.5, -1, -0.5, 0.5] as const
const HEX_UNIT_Y = [0, SQRT3 / 2, SQRT3 / 2, 0, -SQRT3 / 2, -SQRT3 / 2] as const

function traceFlatHex(ctx: CanvasRenderingContext2D, cx: number, cy: number, r: number) {
  ctx.beginPath()
  ctx.moveTo(cx + r * HEX_UNIT_X[0], cy + r * HEX_UNIT_Y[0])
  for (let i = 1; i < 6; i++) {
    ctx.lineTo(cx + r * HEX_UNIT_X[i], cy + r * HEX_UNIT_Y[i])
  }
  ctx.closePath()
}

function pointInFlatHex(dx: number, dy: number, r: number): boolean {
  const ax = Math.abs(dx)
  const ay = Math.abs(dy)
  if (ax > r || ay > (SQRT3 / 2) * r) return false
  return SQRT3 * ax + ay <= SQRT3 * r
}

function traceRoundedRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  radius: number,
) {
  const r = Math.min(radius, w / 2, h / 2)
  ctx.beginPath()
  ctx.moveTo(x + r, y)
  ctx.lineTo(x + w - r, y)
  ctx.quadraticCurveTo(x + w, y, x + w, y + r)
  ctx.lineTo(x + w, y + h - r)
  ctx.quadraticCurveTo(x + w, y + h, x + w - r, y + h)
  ctx.lineTo(x + r, y + h)
  ctx.quadraticCurveTo(x, y + h, x, y + h - r)
  ctx.lineTo(x, y + r)
  ctx.quadraticCurveTo(x, y, x + r, y)
  ctx.closePath()
}

function canvasFallbackColors(isDark: boolean, themeKey?: string): CanvasColors {
  const isHive = themeKey === 'hive-light' || themeKey === 'hive-dark'
  if (isHive) {
    return isDark
      ? { surface: '#1a140c', layer: '#221a10', ink: '#f6efe4', muted: '#b6a48c', accent: '#fbbf24', stroke: '#f5d08a24', isHive: true }
      : { surface: '#fffdf9', layer: '#fbf7ef', ink: '#22190f', muted: '#6d5b47', accent: '#b45309', stroke: '#3c24081c', isHive: true }
  }
  return isDark
    ? { surface: '#272727', layer: '#2c2c2c', ink: '#f3f3f3', muted: '#bdbdbd', accent: '#60cdff', stroke: '#ffffff14', isHive: false }
    : { surface: '#ffffff', layer: '#fafafa', ink: '#242424', muted: '#616161', accent: '#0067c0', stroke: '#00000016', isHive: false }
}

function readCanvasColors(isDark: boolean, themeKey?: string): CanvasColors {
  const fallback = canvasFallbackColors(isDark, themeKey)
  const style = getComputedStyle(document.documentElement)
  const token = (name: string, hex: string) => style.getPropertyValue(name).trim() || hex
  return {
    surface: token('--app-surface', fallback.surface),
    layer: token('--app-layer', fallback.layer),
    ink: token('--app-text', fallback.ink),
    muted: token('--app-secondary', fallback.muted),
    accent: token('--app-accent', fallback.accent),
    stroke: token('--app-stroke', fallback.stroke),
    isHive: fallback.isHive,
  }
}

export const GraphCanvasViewport = memo(function GraphCanvasViewport(props: GraphCanvasViewportProps) {
  const { t } = useTranslation()
  const { active, topology, controllerRef, onSelectNode } = props
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const containerRef = useRef<HTMLDivElement | null>(null)
  const cameraRef = useRef({ x: 0, y: 0, scale: 1, targetX: 0, targetY: 0, targetScale: 1 })
  const nodesRef = useRef<GraphNode[]>([])
  const nodeMapRef = useRef(new Map<string, GraphNode>())
  const hoveredRef = useRef<string | null>(null)
  const invalidateRef = useRef<() => void>(() => {})
  const fitRef = useRef<() => void>(() => {})
  const fittedRef = useRef(true)
  const dragRef = useRef<{
    startX: number; startY: number; cameraX: number; cameraY: number; moved: boolean
  } | null>(null)
  const latestPropsRef = useRef(props)
  latestPropsRef.current = props

  useEffect(() => {
    nodesRef.current = topology.nodes
    nodeMapRef.current = topology.nodeById
    hoveredRef.current = null
    fittedRef.current = true
    fitRef.current()
    invalidateRef.current()
  }, [topology])

  const focusWorldPoint = useCallback((wx: number, wy: number, scale = 1.18) => {
    fittedRef.current = false
    const cam = cameraRef.current
    cam.targetX = -wx * scale
    cam.targetY = -wy * scale
    cam.targetScale = scale
    invalidateRef.current()
  }, [])

  const resetCamera = useCallback(() => {
    fittedRef.current = true
    fitRef.current()
    invalidateRef.current()
  }, [])

  const zoom = useCallback((factor: number) => {
    fittedRef.current = false
    const cam = cameraRef.current
    const scale = Math.min(3.2, Math.max(0.14, cam.targetScale * factor))
    const ratio = scale / cam.targetScale
    cam.targetX *= ratio
    cam.targetY *= ratio
    cam.targetScale = scale
    invalidateRef.current()
  }, [])

  useImperativeHandle(controllerRef, () => ({
    zoomIn: () => zoom(1.22),
    zoomOut: () => zoom(0.82),
    resetCamera,
    focusWorldPoint,
    focusNodeById: (nodeId: string, scale = 1.18) => {
      const node = nodeMapRef.current.get(nodeId)
      if (node) focusWorldPoint(node.x, node.y, scale)
    },
  }), [focusWorldPoint, resetCamera, zoom])

  const screenToWorld = useCallback((clientX: number, clientY: number) => {
    const rect = canvasRef.current?.getBoundingClientRect()
    if (!rect) return { wx: 0, wy: 0 }
    const cam = cameraRef.current
    return {
      wx: (clientX - rect.left - rect.width / 2 - cam.x) / cam.scale,
      wy: (clientY - rect.top - rect.height / 2 - cam.y) / cam.scale,
    }
  }, [])

  const findNodeAt = useCallback((wx: number, wy: number): GraphNode | null => {
    const nodes = nodesRef.current
    const scale = cameraRef.current.scale
    // Check domain headers first (highest visual layer).
    for (let i = nodes.length - 1; i >= 0; i--) {
      const node = nodes[i]
      if (node.kind !== 'lobe') continue
      const dx = wx - node.x
      const dy = wy - node.y
      const hitHalfW = Math.max(node.width / 2, 32 / scale)
      const hitHalfH = Math.max(node.height / 2, 14 / scale)
      if (Math.abs(dx) <= hitHalfW && Math.abs(dy) <= hitHalfH) return node
    }
    // Exact flat-top hexagon hit test for honeycomb cells (keywords prioritized if borderline).
    for (let i = nodes.length - 1; i >= 0; i--) {
      const node = nodes[i]
      if (node.kind === 'lobe') continue
      const r = (node.hexRadius ?? HEX_CELL_DRAW_RADIUS) + 1.2 / Math.max(0.5, scale)
      if (pointInFlatHex(wx - node.x, wy - node.y, r)) return node
    }
    return null
  }, [])

  useEffect(() => {
    const canvas = canvasRef.current
    if (!canvas) return
    const onWheel = (event: WheelEvent) => {
      event.preventDefault()
      fittedRef.current = false
      const cam = cameraRef.current
      const rect = canvas.getBoundingClientRect()
      const mx = event.clientX - rect.left - rect.width / 2
      const my = event.clientY - rect.top - rect.height / 2
      const scale = Math.min(3.2, Math.max(0.14, cam.targetScale * (event.deltaY < 0 ? 1.12 : 0.89)))
      const ratio = scale / cam.targetScale
      cam.targetX = mx - (mx - cam.targetX) * ratio
      cam.targetY = my - (my - cam.targetY) * ratio
      cam.targetScale = scale
      invalidateRef.current()
    }
    canvas.addEventListener('wheel', onWheel, { passive: false })
    return () => canvas.removeEventListener('wheel', onWheel)
  }, [])

  useEffect(() => {
    if (!active) return
    const canvas = canvasRef.current
    const container = containerRef.current
    const ctx = canvas?.getContext('2d', { alpha: false })
    if (!canvas || !container || !ctx) return
    let frameId = 0
    let width = 1
    let height = 1
    let dpr = 1
    const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)')
    let colorCache: { key: string; colors: CanvasColors } | null = null

    const resolveColors = (isDark: boolean, themeKey?: string): CanvasColors => {
      const expectedKey = themeKey ?? (isDark ? 'dark' : 'light')
      const cached = colorCache
      if (cached && cached.key === expectedKey) return cached.colors
      const domTheme = document.documentElement.dataset.theme
      if (document.documentElement.classList.contains('dark') !== isDark || (themeKey && domTheme && domTheme !== themeKey)) {
        return canvasFallbackColors(isDark, themeKey)
      }
      const colors = readCanvasColors(isDark, themeKey)
      colorCache = { key: expectedKey, colors }
      return colors
    }

    const renderFrame = () => {
      frameId = 0
      if (document.hidden) return
      const latest = latestPropsRef.current
      const cam = cameraRef.current
      const moving = Math.abs(cam.targetX - cam.x) > 0.1 ||
        Math.abs(cam.targetY - cam.y) > 0.1 || Math.abs(cam.targetScale - cam.scale) > 0.0005
      const amount = reducedMotion.matches || !moving ? 1 : 0.3
      cam.x += (cam.targetX - cam.x) * amount
      cam.y += (cam.targetY - cam.y) * amount
      cam.scale += (cam.targetScale - cam.scale) * amount

      const { surface, layer, ink, muted, accent, stroke, isHive } = resolveColors(latest.isDark, latest.themeKey)
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
      ctx.globalAlpha = 1
      ctx.fillStyle = surface
      ctx.fillRect(0, 0, width, height)

      ctx.translate(width / 2 + cam.x, height / 2 + cam.y)
      ctx.scale(cam.scale, cam.scale)

      const left = (-width / 2 - cam.x) / cam.scale
      const right = (width / 2 - cam.x) / cam.scale
      const top = (-height / 2 - cam.y) / cam.scale
      const bottom = (height / 2 - cam.y) / cam.scale

      // Layer 0: Whisper-quiet architectural honeycomb drafting grid on the canvas.
      if (cam.scale >= 0.28) {
        const bgRadius = HEX_LATTICE_RADIUS * (cam.scale < 0.55 ? 3 : 2)
        const colStep = bgRadius * 1.5
        const rowStep = bgRadius * SQRT3
        const qMin = Math.floor(left / colStep) - 1
        const qMax = Math.ceil(right / colStep) + 1
        const estCols = qMax - qMin + 1
        const estRows = Math.ceil((bottom - top) / rowStep) + 3
        if (estCols * estRows <= 420) {
          ctx.strokeStyle = stroke
          ctx.lineWidth = 0.85 / cam.scale
          ctx.globalAlpha = Math.min(0.65, (cam.scale - 0.24) * 0.9)
          ctx.beginPath()
          for (let q = qMin; q <= qMax; q++) {
            const cx = colStep * q
            const rMin = Math.floor((top / rowStep) - q / 2) - 1
            const rMax = Math.ceil((bottom / rowStep) - q / 2) + 1
            for (let r = rMin; r <= rMax; r++) {
              const cy = rowStep * (r + q / 2)
              const dr = bgRadius * 0.96
              ctx.moveTo(cx + dr * HEX_UNIT_X[0], cy + dr * HEX_UNIT_Y[0])
              for (let i = 1; i < 6; i++) {
                ctx.lineTo(cx + dr * HEX_UNIT_X[i], cy + dr * HEX_UNIT_Y[i])
              }
              ctx.closePath()
            }
          }
          ctx.stroke()
        }
      }

      const focusId = hoveredRef.current ?? latest.selectedNodeId
      const neighbors = focusId ? latest.adjacencyMap.get(focusId) : undefined
      const focusNode = focusId ? nodeMapRef.current.get(focusId) : undefined

      // Layer 1: Subtle perimeter ghost wax cells giving each domain comb an organic honeycomb edge.
      for (const region of latest.topology.regions) {
        if (region.x + region.width / 2 + 40 < left || region.x - region.width / 2 - 40 > right ||
          region.y + region.height / 2 + 40 < top || region.y - region.height / 2 - 40 > bottom) continue
        const colors = resolveDomainCellColors(region.domainId, latest.isDark, isHive, region.colorIndex)
        const regionFocused = !focusId || focusNode?.domainId === region.domainId
        ctx.fillStyle = colors.cellFill
        ctx.strokeStyle = colors.stroke
        ctx.lineWidth = 0.85 / Math.max(0.6, cam.scale)
        for (const ghost of region.ghostCells) {
          if (ghost.x + region.cellRadius < left || ghost.x - region.cellRadius > right ||
            ghost.y + region.cellRadius < top || ghost.y - region.cellRadius > bottom) continue
          traceFlatHex(ctx, ghost.x, ghost.y, region.cellRadius)
          ctx.globalAlpha = regionFocused ? 0.24 : 0.08
          ctx.fill()
          ctx.globalAlpha = regionFocused ? 0.34 : 0.1
          ctx.stroke()
        }
      }

      // Layer 2: Interlocking honeycomb cells (memory cells first, then keyword cells).
      const labelNodes: GraphNode[] = []
      const highlightedCells: GraphNode[] = []
      const bevelColor = latest.isDark ? 'rgba(255, 248, 224, 0.14)' : 'rgba(255, 255, 255, 0.55)'

      for (const node of nodesRef.current) {
        const margin = (node.hexRadius ?? HEX_CELL_DRAW_RADIUS) + 12 / cam.scale
        if (node.x + margin < left || node.x - margin > right ||
          node.y + margin < top || node.y - margin > bottom) continue
        if (node.kind === 'lobe') {
          labelNodes.push(node)
          continue
        }
        const focused = node.id === focusId || node.id === latest.selectedNodeId
        const sameDomain = focusNode?.kind === 'lobe' && node.domainId === focusNode.domainId
        const isNeighbor = Boolean(neighbors?.has(node.id))
        const emphasized = focused || sameDomain || isNeighbor
        const colors = resolveDomainCellColors(node.domainId, latest.isDark, isHive, node.colorIndex)
        const r = node.hexRadius ?? HEX_CELL_DRAW_RADIUS

        ctx.globalAlpha = focusId && !emphasized ? 0.24 : 1

        if (node.kind === 'memory') {
          // Soft translucent wax cell + tiny inner nectar hex pip.
          traceFlatHex(ctx, node.x, node.y, r)
          ctx.fillStyle = colors.cellFill
          ctx.fill()
          ctx.strokeStyle = isNeighbor && focusId ? colors.marker : colors.stroke
          ctx.lineWidth = (isNeighbor && focusId ? 1.4 : 0.95) / Math.max(0.65, cam.scale)
          ctx.stroke()

          // Inner miniature hexagon pip representing the stored memory.
          const pipRadius = emphasized ? 5.6 : 4.2
          traceFlatHex(ctx, node.x, node.y, pipRadius)
          ctx.fillStyle = focused ? accent : colors.marker
          ctx.globalAlpha = focusId && !emphasized ? 0.16 : emphasized ? 0.92 : 0.52
          ctx.fill()
        } else {
          // Keyword cell: sculpted honeycomb wall + coverage-scaled honey core hexagon.
          traceFlatHex(ctx, node.x, node.y, r)
          ctx.fillStyle = colors.keywordFill
          ctx.fill()

          // Inner honey-fill core encodes memory coverage fullness.
          const fillRatio = node.fillRatio ?? 0.65
          const coreR = r * (0.44 + fillRatio * 0.44)
          traceFlatHex(ctx, node.x, node.y, coreR)
          ctx.fillStyle = colors.honeyCore
          ctx.fill()

          // Crisp outer cell wall stroke.
          traceFlatHex(ctx, node.x, node.y, r)
          ctx.strokeStyle = isNeighbor && focusId ? colors.marker : colors.stroke
          ctx.lineWidth = (isNeighbor && focusId ? 1.65 : 1.25) / Math.max(0.65, cam.scale)
          ctx.stroke()

          // Subtle top-left beeswax facet highlight for tactile honeycomb relief.
          ctx.beginPath()
          ctx.moveTo(node.x + (r - 1.2) * HEX_UNIT_X[3], node.y + (r - 1.2) * HEX_UNIT_Y[3])
          ctx.lineTo(node.x + (r - 1.2) * HEX_UNIT_X[4], node.y + (r - 1.2) * HEX_UNIT_Y[4])
          ctx.lineTo(node.x + (r - 1.2) * HEX_UNIT_X[5], node.y + (r - 1.2) * HEX_UNIT_Y[5])
          ctx.strokeStyle = bevelColor
          ctx.lineWidth = 1.1 / Math.max(0.7, cam.scale)
          ctx.stroke()
        }

        if (focused) highlightedCells.push(node)
        if (focused || (node.kind === 'keyword' && (node.showLabel || isNeighbor || sameDomain || cam.scale >= 0.72))) {
          labelNodes.push(node)
        }
      }

      // Layer 3: Hive links (quiet inside combs, graceful curved bridges across combs, bright on focus).
      ctx.lineCap = 'round'
      if (latest.showCrossSynapses) {
        for (const edge of latest.topology.edges) {
          const src = nodeMapRef.current.get(edge.sourceId)
          const dst = nodeMapRef.current.get(edge.targetId)
          if (!src || !dst) continue
          if (Math.max(src.x, dst.x) + 40 < left || Math.min(src.x, dst.x) - 40 > right ||
            Math.max(src.y, dst.y) + 40 < top || Math.min(src.y, dst.y) - 40 > bottom) continue
          const focused = src.id === focusId || dst.id === focusId ||
            (focusNode?.kind === 'lobe' && (src.domainId === focusNode.domainId || dst.domainId === focusNode.domainId))
          const bridge = edge.kind === 'shared-keyword' || edge.kind === 'shared-memory'
          const cooccur = edge.kind === 'cooccurrence'

          if (focusId) {
            if (!focused) continue
            ctx.globalAlpha = 0.82
          } else {
            ctx.globalAlpha = bridge ? 0.46 : cooccur ? 0.24 : 0.12
          }

          ctx.strokeStyle = focused ? accent : bridge ? accent : muted
          ctx.lineWidth = (focused ? 1.85 : bridge ? 1.25 : cooccur ? 0.9 : 0.65) / Math.max(0.55, cam.scale)

          ctx.beginPath()
          if (bridge || (cooccur && focused)) {
            const mx = (src.x + dst.x) / 2
            const my = (src.y + dst.y) / 2
            const dx = dst.x - src.x
            const dy = dst.y - src.y
            const dist = Math.hypot(dx, dy)
            const bend = Math.min(56, dist * 0.14)
            const nx = dist > 1 ? -dy / dist : 0
            const ny = dist > 1 ? dx / dist : 0
            ctx.moveTo(src.x, src.y)
            ctx.quadraticCurveTo(mx + nx * bend, my + ny * bend, dst.x, dst.y)
          } else {
            ctx.moveTo(src.x, src.y)
            ctx.lineTo(dst.x, dst.y)
          }
          ctx.stroke()

          // Subtle hex anchor pips on cross-hive bridges so endpoints read cleanly.
          if (bridge && (!focusId || focused)) {
            ctx.fillStyle = focused ? accent : muted
            ctx.globalAlpha = focused ? 0.9 : 0.45
            const dotR = 2.4 / Math.max(0.65, cam.scale)
            traceFlatHex(ctx, src.x, src.y, dotR)
            ctx.fill()
            traceFlatHex(ctx, dst.x, dst.y, dotR)
            ctx.fill()
          }
        }
      }

      // Layer 3.5: Crisp accent hex frame on hovered / selected cell(s).
      for (const node of highlightedCells) {
        const r = node.hexRadius ?? HEX_CELL_DRAW_RADIUS
        ctx.globalAlpha = 1
        ctx.strokeStyle = accent
        ctx.lineWidth = 2.1 / Math.max(0.65, cam.scale)
        traceFlatHex(ctx, node.x, node.y, r + 1.8 / Math.max(0.7, cam.scale))
        ctx.stroke()
      }

      // Layer 4: Domain comb header banners + keyword cell typography + hovered memory tooltip pill.
      labelNodes.sort((a, b) => Number(b.kind === 'lobe') - Number(a.kind === 'lobe') ||
        Number(b.id === focusId) - Number(a.id === focusId) ||
        (b.memoryIds.length - a.memoryIds.length))
      const labelRects: Array<{ x: number; y: number; width: number; height: number }> = []
      ctx.textAlign = 'center'
      ctx.textBaseline = 'middle'
      ctx.lineJoin = 'round'

      for (const node of labelNodes) {
        const focused = node.id === focusId || node.id === latest.selectedNodeId

        if (node.kind === 'lobe') {
          const colors = resolveDomainCellColors(node.domainId, latest.isDark, isHive, node.colorIndex)
          const fontSize = Math.max(14, 12.5 / Math.max(0.55, cam.scale))
          const countText = `${node.memoryIds.length}`
          ctx.font = `600 ${fontSize}px ${FONT_FAMILY}`
          const nameW = ctx.measureText(node.label).width * 1.04
          ctx.font = `500 ${fontSize * 0.82}px ${FONT_FAMILY}`
          const countW = ctx.measureText(countText).width * 1.04
          const hexIconR = fontSize * 0.42
          const padX = fontSize * 0.82
          const gap = fontSize * 0.48
          const pillW = padX * 2 + hexIconR * 2 + gap + nameW + gap + countW
          const pillH = fontSize * 1.82
          const pillX = node.x - pillW / 2
          const pillY = node.y - pillH / 2

          ctx.globalAlpha = focusId && focusNode?.domainId !== node.domainId ? 0.55 : 0.96
          traceRoundedRect(ctx, pillX, pillY, pillW, pillH, pillH / 2)
          ctx.fillStyle = layer
          ctx.fill()
          ctx.strokeStyle = focused ? accent : colors.stroke
          ctx.lineWidth = (focused ? 1.6 : 1) / Math.max(0.65, cam.scale)
          ctx.stroke()

          // Miniature flat-top hex emblem inside the header banner.
          const iconCx = pillX + padX + hexIconR
          traceFlatHex(ctx, iconCx, node.y, hexIconR)
          ctx.fillStyle = colors.marker
          ctx.fill()

          // Domain name & memory count.
          ctx.textAlign = 'left'
          ctx.font = `600 ${fontSize}px ${FONT_FAMILY}`
          ctx.fillStyle = focused ? accent : ink
          ctx.fillText(node.label, iconCx + hexIconR + gap, node.y + 0.5)

          ctx.font = `500 ${fontSize * 0.82}px ${FONT_FAMILY}`
          ctx.fillStyle = muted
          ctx.fillText(countText, iconCx + hexIconR + gap + nameW + gap, node.y + 0.5)
          ctx.textAlign = 'center'

          labelRects.push({ x: node.x, y: node.y, width: pillW + 8, height: pillH + 6 })
          continue
        }

        if (labelRects.length >= 72 && !focused) continue

        if (node.kind === 'memory') {
          // Focused memory cell renders a clean floating pill directly above the hex with generous padding.
          const fontSize = Math.max(11, 11.5 / Math.max(0.6, cam.scale))
          const label = node.label.length > 26 ? `${node.label.slice(0, 26)}…` : node.label
          ctx.font = `500 ${fontSize}px ${FONT_FAMILY}`
          const measuredW = ctx.measureText(label).width * 1.08 + 6 / Math.max(0.65, cam.scale)
          const maxTextW = (width - 56) / cam.scale
          const textW = Math.min(measuredW, maxTextW)
          const padX = 12 / Math.max(0.65, cam.scale)
          const pillW = textW + padX * 2
          const pillH = fontSize * 1.85
          const pillCx = Math.max(left + pillW / 2 + 8 / cam.scale,
            Math.min(right - pillW / 2 - 8 / cam.scale, node.x))
          const pillCy = node.y - (node.hexRadius ?? HEX_CELL_DRAW_RADIUS) - pillH / 2 - 8 / cam.scale

          ctx.save()
          ctx.globalAlpha = 0.98
          ctx.shadowColor = latest.isDark ? 'rgba(0, 0, 0, 0.42)' : 'rgba(20, 16, 10, 0.14)'
          ctx.shadowBlur = 10
          ctx.shadowOffsetY = 3
          traceRoundedRect(ctx, pillCx - pillW / 2, pillCy - pillH / 2, pillW, pillH, 6 / Math.max(0.65, cam.scale))
          ctx.fillStyle = layer
          ctx.fill()
          ctx.restore()

          ctx.globalAlpha = 1
          traceRoundedRect(ctx, pillCx - pillW / 2, pillCy - pillH / 2, pillW, pillH, 6 / Math.max(0.65, cam.scale))
          ctx.strokeStyle = accent
          ctx.lineWidth = 1.15 / Math.max(0.65, cam.scale)
          ctx.stroke()

          ctx.textAlign = 'center'
          ctx.fillStyle = ink
          ctx.fillText(label, pillCx, pillCy + 0.5, textW)
          continue
        }

        // Keyword label centered cleanly inside its honeycomb cell.
        const isNeighbor = Boolean(neighbors?.has(node.id))
        const sameDomain = focusNode?.kind === 'lobe' && node.domainId === focusNode.domainId
        const fontSize = Math.max(11, (focused ? 12.5 : 11) / Math.max(0.72, Math.min(1.08, cam.scale)))
        const label = node.label
        ctx.font = `${focused ? 700 : 600} ${fontSize}px ${FONT_FAMILY}`
        const measuredW = ctx.measureText(label).width
        const labelWidth = Math.min(measuredW + 8 / cam.scale, (width - 24) / cam.scale)
        const labelHeight = fontSize * 1.3
        const labelX = Math.max(left + labelWidth / 2 + 6 / cam.scale,
          Math.min(right - labelWidth / 2 - 6 / cam.scale, node.x))
        const labelY = node.y
        const box = { x: labelX, y: labelY, width: labelWidth, height: labelHeight }
        if (!focused && labelRects.some((other) =>
          Math.abs(box.x - other.x) < (box.width + other.width) / 2 &&
          Math.abs(box.y - other.y) < (box.height + other.height) / 2)) continue
        labelRects.push(box)

        const colors = resolveDomainCellColors(node.domainId, latest.isDark, isHive, node.colorIndex)
        ctx.globalAlpha = focusId && !focused && !isNeighbor && !sameDomain ? 0.35 : 1
        ctx.strokeStyle = colors.honeyCore
        ctx.lineWidth = 3.2 / Math.max(0.65, cam.scale)
        ctx.strokeText(label, labelX, labelY, labelWidth - 2 / cam.scale)
        ctx.fillStyle = focused ? accent : ink
        ctx.fillText(label, labelX, labelY, labelWidth - 2 / cam.scale)

        if ((focused || cam.scale >= 1.15) && node.memoryIds.length > 0) {
          const badgeSize = Math.max(9, fontSize * 0.72)
          ctx.font = `500 ${badgeSize}px ${FONT_FAMILY}`
          ctx.fillStyle = muted
          ctx.fillText(`${node.memoryIds.length}`, labelX, labelY + fontSize * 0.92)
        }
      }

      ctx.globalAlpha = 1
      if (moving && !reducedMotion.matches) invalidate()
    }

    const invalidate = () => {
      if (!frameId && !document.hidden) frameId = window.requestAnimationFrame(renderFrame)
    }
    invalidateRef.current = invalidate

    const fit = () => {
      if (!nodesRef.current.length) return
      let minX = Infinity
      let minY = Infinity
      let maxX = -Infinity
      let maxY = -Infinity
      const bounds = [...latestPropsRef.current.topology.regions,
        ...nodesRef.current.filter((node) => node.kind === 'lobe')]
      for (const region of bounds) {
        minX = Math.min(minX, region.x - region.width / 2)
        maxX = Math.max(maxX, region.x + region.width / 2)
        minY = Math.min(minY, region.y - region.height / 2)
        maxY = Math.max(maxY, region.y + region.height / 2)
      }
      const cam = cameraRef.current
      const scale = Math.max(0.14, Math.min(1.22,
        Math.max(1, width - 72) / Math.max(1, maxX - minX),
        Math.max(1, height - 112) / Math.max(1, maxY - minY)))
      cam.targetScale = scale
      cam.targetX = -(minX + maxX) / 2 * scale
      cam.targetY = -(minY + maxY) / 2 * scale - 14
    }
    fitRef.current = fit

    const resize = () => {
      const rect = container.getBoundingClientRect()
      width = Math.max(1, Math.floor(rect.width))
      height = Math.max(1, Math.floor(rect.height))
      dpr = Math.min(2, window.devicePixelRatio || 1)
      canvas.width = Math.floor(width * dpr)
      canvas.height = Math.floor(height * dpr)
      if (fittedRef.current) fit()
      invalidate()
    }

    const observer = new ResizeObserver(resize)
    observer.observe(container)
    const onVisibilityChange = () => {
      if (document.hidden) {
        window.cancelAnimationFrame(frameId)
        frameId = 0
      } else invalidate()
    }
    document.addEventListener('visibilitychange', onVisibilityChange)
    resize()
    return () => {
      window.cancelAnimationFrame(frameId)
      observer.disconnect()
      document.removeEventListener('visibilitychange', onVisibilityChange)
      invalidateRef.current = () => {}
      fitRef.current = () => {}
      dragRef.current = null
    }
  }, [active])

  useEffect(() => {
    invalidateRef.current()
  }, [props.isDark, props.themeKey, props.selectedNodeId, props.adjacencyMap, props.showCrossSynapses])

  const handlePointerDown = useCallback((event: React.PointerEvent<HTMLCanvasElement>) => {
    if (event.button !== 0) return
    event.currentTarget.focus()
    event.currentTarget.setPointerCapture(event.pointerId)
    dragRef.current = {
      startX: event.clientX, startY: event.clientY,
      cameraX: cameraRef.current.x, cameraY: cameraRef.current.y, moved: false,
    }
  }, [])

  const handlePointerMove = useCallback((event: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current
    if (drag) {
      const dx = event.clientX - drag.startX
      const dy = event.clientY - drag.startY
      if (Math.abs(dx) > 3 || Math.abs(dy) > 3) drag.moved = true
      if (!drag.moved) return
      fittedRef.current = false
      const cam = cameraRef.current
      cam.x = cam.targetX = drag.cameraX + dx
      cam.y = cam.targetY = drag.cameraY + dy
      invalidateRef.current()
      return
    }
    const { wx, wy } = screenToWorld(event.clientX, event.clientY)
    const hit = findNodeAt(wx, wy)
    const nextId = hit?.id ?? null
    if (hoveredRef.current !== nextId) {
      hoveredRef.current = nextId
      event.currentTarget.style.cursor = hit ? 'pointer' : 'grab'
      event.currentTarget.title = hit ? (hit.kind === 'keyword'
        ? t('memory.brainGraph.wordTooltip', { word: hit.label, count: hit.memoryIds.length, frequency: hit.frequency })
        : hit.label) : ''
      invalidateRef.current()
    }
  }, [screenToWorld, findNodeAt, t])

  const handlePointerUp = useCallback((event: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current
    dragRef.current = null
    if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId)
    if (!drag || drag.moved) return
    const { wx, wy } = screenToWorld(event.clientX, event.clientY)
    onSelectNode(findNodeAt(wx, wy)?.id ?? null)
  }, [screenToWorld, findNodeAt, onSelectNode])

  const handleDoubleClick = useCallback((event: React.MouseEvent<HTMLCanvasElement>) => {
    const { wx, wy } = screenToWorld(event.clientX, event.clientY)
    const hit = findNodeAt(wx, wy)
    if (!hit) return
    onSelectNode(hit.id)
    focusWorldPoint(hit.x, hit.y, hit.kind === 'lobe' ? 1.05 : 1.38)
  }, [screenToWorld, findNodeAt, onSelectNode, focusWorldPoint])

  const clearHover = useCallback(() => {
    hoveredRef.current = null
    if (canvasRef.current) {
      canvasRef.current.style.cursor = 'grab'
      canvasRef.current.title = ''
    }
    invalidateRef.current()
  }, [])

  const handleKeyDown = useCallback((event: React.KeyboardEvent<HTMLCanvasElement>) => {
    if (event.key === 'Escape') {
      hoveredRef.current = null
      onSelectNode(null)
      invalidateRef.current()
      return
    }
    if (!['ArrowRight', 'ArrowDown', 'ArrowLeft', 'ArrowUp'].includes(event.key)) return
    event.preventDefault()
    const nodes = nodesRef.current
    if (!nodes.length) return
    const current = nodes.findIndex((node) => node.id === latestPropsRef.current.selectedNodeId)
    const direction = event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : -1
    const index = current < 0 ? 0 : (current + direction + nodes.length) % nodes.length
    const node = nodes[index]
    hoveredRef.current = null
    focusWorldPoint(node.x, node.y)
    onSelectNode(node.id)
  }, [onSelectNode, focusWorldPoint])

  const isHiveTheme = props.themeKey === 'hive-light' || props.themeKey === 'hive-dark'
  const legendKeywordFill = isHiveTheme
    ? (props.isDark ? '#3a2c18' : '#fbf3e2')
    : (props.isDark ? '#233041' : '#eaf2fb')
  const legendKeywordCore = isHiveTheme
    ? (props.isDark ? '#a8701d' : '#e0a94c')
    : (props.isDark ? '#4a7bb0' : '#6c9dd1')
  const legendStroke = isHiveTheme
    ? (props.isDark ? '#8a6932' : '#cfa868')
    : (props.isDark ? '#5a7899' : '#96b7da')

  return (
    <div ref={containerRef} className="relative h-full min-w-0 flex-1 overflow-hidden">
      <canvas
        ref={canvasRef}
        tabIndex={0}
        role="group"
        aria-label={t('memory.brainGraph.title')}
        aria-describedby="memory-graph-interaction-hint"
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onDoubleClick={handleDoubleClick}
        onPointerCancel={() => { dragRef.current = null; clearHover() }}
        onLostPointerCapture={() => { dragRef.current = null }}
        onPointerLeave={clearHover}
        onKeyDown={handleKeyDown}
        className="block h-full w-full touch-none cursor-grab select-none focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-blue-500 active:cursor-grabbing"
      />
      {props.loading && topology.keywordCount === 0 && (
        <div role="status" className="pointer-events-none absolute inset-0 flex items-center justify-center text-sm text-gray-600 dark:text-gray-300">
          {t('memory.brainGraph.keywordLoading')}
        </div>
      )}
      <div role="status" aria-live="polite" className="sr-only">
        {props.selectedNodeId ? topology.nodeById.get(props.selectedNodeId)?.label : ''}
      </div>
      {!props.loading && topology.keywordCount === 0 && (
        <div role="status" className="pointer-events-none absolute inset-0 flex items-center justify-center p-6">
          <div className="max-w-sm text-center">
            <HoneycombIcon size={32} className="mx-auto text-gray-500 dark:text-gray-300" />
            <p className="mt-2 text-sm font-semibold text-gray-900 dark:text-gray-100">
              {t(props.searchActive ? 'memory.brainGraph.noSearchResults' : 'memory.brainGraph.emptyTitle')}
            </p>
            {!props.searchActive && (
              <p className="mt-1 text-xs text-gray-600 dark:text-gray-300">
                {t(props.longTermOnly ? 'memory.brainGraph.longTermEmptyHint' : 'memory.brainGraph.emptyHint')}
              </p>
            )}
          </div>
        </div>
      )}
      <div className="pointer-events-none absolute bottom-3 left-3 right-3 flex flex-wrap items-center gap-x-4 gap-y-1 rounded-md border border-gray-200 bg-white/95 px-3 py-2 text-[11px] text-gray-700 dark:border-gray-700 dark:bg-gray-800/95 dark:text-gray-200">
        <span className="inline-flex items-center gap-1.5">
          <HexSwatch fill={legendKeywordFill} stroke={legendStroke} innerFill={legendKeywordCore} size={13} />
          {t('memory.brainGraph.keywordLegend')}
        </span>
        <span className="inline-flex items-center gap-1.5">
          <HexSwatch fill={legendKeywordFill} stroke={legendStroke} size={13} />
          {t('memory.brainGraph.sampleMemoryLegend')}
        </span>
        <span>{t('memory.brainGraph.sizeLegend')}</span>
        <span className="inline-flex items-center gap-1.5">
          <span className="w-5 border-t border-gray-500 dark:border-gray-400" />
          {t('memory.brainGraph.bridgeLegend')}
        </span>
        <span id="memory-graph-interaction-hint" className="text-gray-600 dark:text-gray-300">
          {t('memory.brainGraph.interactionHint')}
        </span>
      </div>
    </div>
  )
})
