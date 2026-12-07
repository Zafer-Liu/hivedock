import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ChevronRight, Cpu, Play, Radio, Sparkles } from 'lucide-react'
import logoUrl from '../assets/logo.png'

export interface HiveSwarmClient {
  id: string
  label: string
  captureReady: boolean
  captureDetail: string
  distributeReady: boolean
  distributeDetail: string
}

export type BeeDirection = 'collect' | 'distribute'

export interface HiveSwarmEvent {
  seq: number
  clientId: string
  direction: BeeDirection
  detail?: string
}

interface NodeLayout {
  client: HiveSwarmClient
  x: number
  y: number
  isLeft: boolean
  curve: CubicBezier
}

interface CubicBezier {
  x0: number
  y0: number
  x1: number
  y1: number
  x2: number
  y2: number
  x3: number
  y3: number
  d: string
}

interface ActiveBee {
  clientIdx: number
  direction: BeeDirection
  progress: number
  speed: number
  wingPhase: number
}

const MIN_VIEW_WIDTH = 660
const MAX_VIEW_WIDTH = 1680
const BASE_NODE_HALF_W = 74
const NODE_H = 30
const HUB_HALF_W = 60
const MAX_CONCURRENT_BEES = 8
const ACTIVE_SOURCE_CADENCE_MS = 1250

function evalCubicPoint(c: CubicBezier, t: number): { x: number; y: number } {
  const u = 1 - t
  const tt = t * t
  const uu = u * u
  const uuu = uu * u
  const ttt = tt * t
  return {
    x: uuu * c.x0 + 3 * uu * t * c.x1 + 3 * u * tt * c.x2 + ttt * c.x3,
    y: uuu * c.y0 + 3 * uu * t * c.y1 + 3 * u * tt * c.y2 + ttt * c.y3,
  }
}

function evalCubicTangent(c: CubicBezier, t: number): { dx: number; dy: number } {
  const u = 1 - t
  return {
    dx:
      3 * u * u * (c.x1 - c.x0) +
      6 * u * t * (c.x2 - c.x1) +
      3 * t * t * (c.x3 - c.x2),
    dy:
      3 * u * u * (c.y1 - c.y0) +
      6 * u * t * (c.y2 - c.y1) +
      3 * t * t * (c.y3 - c.y2),
  }
}

function easeInOutSine(t: number): number {
  return -(Math.cos(Math.PI * t) - 1) / 2
}

/** Map raw source / client_name strings from SQLite logs back to a topology client id. */
export function resolveSwarmClientId(raw: string, clientIds: readonly string[]): string | null {
  const lower = raw.trim().toLowerCase()
  if (!lower) return null
  if (clientIds.includes(lower)) return lower
  const aliases: Record<string, string> = {
    'claude code': 'claude',
    'claude desktop': 'claude',
    claude_cli: 'claude',
    claude_desktop: 'claude',
    codex_cli: 'codex',
    codex_desktop: 'codex',
    'deepseek harness': 'dsh',
    deepseek: 'dsh',
    'gemini cli': 'gemini',
    'github copilot': 'copilot',
    'minimax code': 'minimax',
  }
  const mapped = aliases[lower]
  if (mapped && clientIds.includes(mapped)) return mapped
  for (const id of clientIds) {
    if (lower.includes(id)) return id
  }
  return null
}

export const HiveSwarmTopology = memo(function HiveSwarmTopology({
  clients,
  liveEvents,
  activeSources = [],
  active = true,
  onOpenCapture,
  onOpenInjection,
}: {
  clients: readonly HiveSwarmClient[]
  liveEvents: readonly HiveSwarmEvent[]
  activeSources?: readonly string[]
  active?: boolean
  onOpenCapture?: () => void
  onOpenInjection?: () => void
}) {
  const { t } = useTranslation()
  const stageRef = useRef<HTMLDivElement | null>(null)
  const [stageWidth, setStageWidth] = useState<number>(MIN_VIEW_WIDTH)
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [lastActivity, setLastActivity] = useState<{ label: string; direction: BeeDirection; detail?: string } | null>(null)
  const [reducedMotion, setReducedMotion] = useState<boolean>(() =>
    typeof window !== 'undefined' && typeof window.matchMedia === 'function'
      ? window.matchMedia('(prefers-reduced-motion: reduce)').matches
      : false,
  )

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return
    const mq = window.matchMedia('(prefers-reduced-motion: reduce)')
    const onChange = (event: MediaQueryListEvent) => setReducedMotion(event.matches)
    mq.addEventListener('change', onChange)
    return () => mq.removeEventListener('change', onChange)
  }, [])

  const hasClients = clients.length > 0
  useEffect(() => {
    if (!hasClients) return
    const el = stageRef.current
    if (!el || typeof ResizeObserver === 'undefined') return
    const update = (rawWidth: number) => {
      const next = Math.round(rawWidth)
      if (next > 0) {
        setStageWidth((prev) => (Math.abs(prev - next) >= 2 ? next : prev))
      }
    }
    update(el.clientWidth)
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0]
      if (entry) update(entry.contentRect.width)
    })
    observer.observe(el)
    return () => observer.disconnect()
  }, [hasClients])

  const { layouts, viewWidth, viewHeight, centerX, centerY, nodeHalfW } = useMemo(() => {
    const vw = Math.max(MIN_VIEW_WIDTH, Math.min(stageWidth, MAX_VIEW_WIDTH))
    const cx = vw / 2
    const extraW = Math.max(0, vw - MIN_VIEW_WIDTH)
    const halfW = Math.round(BASE_NODE_HALF_W + Math.min(30, extraW * 0.045))
    const edgePad = Math.round(20 + Math.min(84, extraW * 0.095))
    const arcMax = Math.round(14 + Math.min(18, extraW * 0.022))

    const leftCount = Math.ceil(clients.length / 2)
    const rightCount = clients.length - leftCount
    const rows = Math.max(leftCount, rightCount, 3)
    const rowStep = 44
    const padY = 34
    const height = Math.max(220, padY * 2 + (rows - 1) * rowStep)
    const cy = height / 2

    const computeColumn = (slice: readonly HiveSwarmClient[], isLeft: boolean): NodeLayout[] => {
      const span = slice.length > 1 ? (slice.length - 1) * rowStep : 0
      const startY = cy - span / 2
      return slice.map((client, idx) => {
        const y = startY + idx * rowStep
        const norm = slice.length > 1 ? (idx / (slice.length - 1)) * 2 - 1 : 0
        const arcOffset = Math.round((1 - norm * norm) * arcMax)
        const baseX = isLeft ? edgePad + halfW + arcMax : vw - edgePad - halfW - arcMax
        const x = isLeft ? baseX - arcOffset : baseX + arcOffset
        const x0 = isLeft ? x + halfW : x - halfW
        const x3 = isLeft ? cx - HUB_HALF_W : cx + HUB_HALF_W
        const curveSpan = Math.max(60, Math.abs(x3 - x0))
        const ctrl = Math.round(curveSpan * 0.46) * (isLeft ? 1 : -1)
        const curve: CubicBezier = {
          x0,
          y0: y,
          x1: x0 + ctrl,
          y1: y,
          x2: x3 - ctrl,
          y2: cy,
          x3,
          y3: cy,
          d: `M ${x0} ${y} C ${x0 + ctrl} ${y}, ${x3 - ctrl} ${cy}, ${x3} ${cy}`,
        }
        return { client, x, y, isLeft, curve }
      })
    }

    const leftLayouts = computeColumn(clients.slice(0, leftCount), true)
    const rightLayouts = computeColumn(clients.slice(leftCount), false)
    return {
      layouts: [...leftLayouts, ...rightLayouts],
      viewWidth: vw,
      viewHeight: height,
      centerX: cx,
      centerY: cy,
      nodeHalfW: halfW,
    }
  }, [clients, stageWidth])

  const effectiveSelectedId = useMemo(
    () => (selectedId && clients.some((c) => c.id === selectedId) ? selectedId : null),
    [clients, selectedId],
  )

  const selectedClient = useMemo(
    () => (effectiveSelectedId ? clients.find((c) => c.id === effectiveSelectedId) ?? null : null),
    [clients, effectiveSelectedId],
  )

  const toggleSelectClient = useCallback((id: string) => {
    setSelectedId((current) => (current === id ? null : id))
  }, [])

  const captureCount = useMemo(() => clients.filter((c) => c.captureReady).length, [clients])
  const distributeCount = useMemo(() => clients.filter((c) => c.distributeReady).length, [clients])
  const resolvedActiveSourceIds = useMemo(() => {
    const clientIds = clients.map((c) => c.id)
    const ids = new Set<string>()
    for (const raw of activeSources) {
      const resolved = resolveSwarmClientId(raw, clientIds)
      if (resolved) ids.add(resolved)
    }
    return ids
  }, [activeSources, clients])
  const activeSourceLabels = useMemo(
    () => clients.filter((c) => resolvedActiveSourceIds.has(c.id)).map((c) => c.label),
    [clients, resolvedActiveSourceIds],
  )

  const layoutsRef = useRef<NodeLayout[]>(layouts)
  const activeRef = useRef<boolean>(active)
  const reducedMotionRef = useRef<boolean>(reducedMotion)
  const beesRef = useRef<ActiveBee[]>([])
  const rafIdRef = useRef<number>(0)
  const lastTimeRef = useRef<number>(0)
  const lastSeqRef = useRef<number>(0)
  const hivePulseRef = useRef<number>(0)
  const nodePulseValuesRef = useRef<number[]>([])
  const nodePulseColorsRef = useRef<string[]>([])

  const beeGroupRefs = useRef<Array<SVGGElement | null>>([])
  const wingLeftRefs = useRef<Array<SVGEllipseElement | null>>([])
  const wingRightRefs = useRef<Array<SVGEllipseElement | null>>([])
  const cargoRefs = useRef<Array<SVGCircleElement | null>>([])
  const trailRefs = useRef<Array<Array<SVGCircleElement | null>>>(
    Array.from({ length: MAX_CONCURRENT_BEES }, () => []),
  )
  const hiveRippleRef = useRef<SVGPolygonElement | null>(null)
  const nodePulseRefs = useRef<Array<SVGCircleElement | null>>([])

  useEffect(() => {
    layoutsRef.current = layouts
    nodePulseValuesRef.current = Array(layouts.length).fill(0)
    nodePulseColorsRef.current = Array(layouts.length).fill('#10b981')
  }, [layouts])

  useEffect(() => {
    activeRef.current = active
  }, [active])

  useEffect(() => {
    reducedMotionRef.current = reducedMotion
  }, [reducedMotion])

  const clearVisualSprites = useCallback(() => {
    for (let i = 0; i < MAX_CONCURRENT_BEES; i++) {
      beeGroupRefs.current[i]?.setAttribute('opacity', '0')
      for (let k = 0; k < 3; k++) {
        trailRefs.current[i]?.[k]?.setAttribute('opacity', '0')
      }
    }
    hiveRippleRef.current?.setAttribute('opacity', '0')
    for (let i = 0; i < nodePulseRefs.current.length; i++) {
      nodePulseRefs.current[i]?.setAttribute('opacity', '0')
    }
  }, [])

  // On-demand animation pump: runs ONLY while at least one bee or arrival ripple is active.
  const ensureRunning = useCallback(() => {
    if (rafIdRef.current !== 0 || !activeRef.current || reducedMotionRef.current) return
    lastTimeRef.current = performance.now()

    const tick = (now: number) => {
      if (!activeRef.current || reducedMotionRef.current) {
        rafIdRef.current = 0
        clearVisualSprites()
        return
      }
      const dt = Math.min((now - lastTimeRef.current) / 1000, 0.05)
      lastTimeRef.current = now

      const curLayouts = layoutsRef.current
      let hasWork = false

      if (hivePulseRef.current > 0) {
        hivePulseRef.current = Math.max(0, hivePulseRef.current - dt * 2.1)
        hasWork = hasWork || hivePulseRef.current > 0
      }
      if (hiveRippleRef.current) {
        const p = hivePulseRef.current
        const scale = 1 + (1 - p) * 0.22
        hiveRippleRef.current.setAttribute('transform', `scale(${scale.toFixed(3)})`)
        hiveRippleRef.current.setAttribute('opacity', p > 0.01 ? (p * 0.65).toFixed(3) : '0')
      }

      for (let i = 0; i < nodePulseValuesRef.current.length; i++) {
        if (nodePulseValuesRef.current[i] > 0) {
          nodePulseValuesRef.current[i] = Math.max(0, nodePulseValuesRef.current[i] - dt * 2.3)
          hasWork = hasWork || nodePulseValuesRef.current[i] > 0
        }
        const el = nodePulseRefs.current[i]
        if (el) {
          const val = nodePulseValuesRef.current[i]
          el.setAttribute('stroke', nodePulseColorsRef.current[i] ?? '#10b981')
          el.setAttribute('r', (3 + (1 - val) * 8).toFixed(2))
          el.setAttribute('opacity', val > 0.01 ? (val * 0.78).toFixed(3) : '0')
        }
      }

      // Advance active event bees and remove finished flights
      const nextBees: ActiveBee[] = []
      for (const bee of beesRef.current) {
        if (!curLayouts[bee.clientIdx]) continue
        bee.progress += dt * bee.speed
        if (bee.progress >= 1) {
          if (bee.direction === 'collect') {
            hivePulseRef.current = 1
          } else {
            nodePulseValuesRef.current[bee.clientIdx] = 1
            nodePulseColorsRef.current[bee.clientIdx] = '#10b981'
          }
          hasWork = true
          continue
        }
        nextBees.push(bee)
      }
      beesRef.current = nextBees
      if (nextBees.length > 0) hasWork = true

      for (let i = 0; i < MAX_CONCURRENT_BEES; i++) {
        const bee = nextBees[i]
        if (!bee) {
          beeGroupRefs.current[i]?.setAttribute('opacity', '0')
          for (let k = 0; k < 3; k++) {
            trailRefs.current[i]?.[k]?.setAttribute('opacity', '0')
          }
          continue
        }

        const curve = curLayouts[bee.clientIdx].curve
        const eased = easeInOutSine(Math.min(Math.max(bee.progress, 0), 1))
        const tVal = bee.direction === 'collect' ? eased : 1 - eased
        const pt = evalCubicPoint(curve, tVal)
        const tan = evalCubicTangent(curve, tVal)
        const dirSign = bee.direction === 'collect' ? 1 : -1
        const angleDeg = (Math.atan2(tan.dy * dirSign, tan.dx * dirSign) * 180) / Math.PI
        const bob = Math.sin(now * 0.014 + bee.wingPhase * 2) * 1.4

        const groupEl = beeGroupRefs.current[i]
        if (groupEl) {
          const edgeFade = Math.min(bee.progress * 10, (1 - bee.progress) * 10, 1)
          groupEl.setAttribute(
            'transform',
            `translate(${pt.x.toFixed(2)}, ${(pt.y + bob).toFixed(2)}) rotate(${angleDeg.toFixed(1)})`,
          )
          groupEl.setAttribute('opacity', edgeFade.toFixed(3))
        }

        const flap = 0.45 + 0.55 * Math.abs(Math.sin(now * 0.064 + bee.wingPhase))
        wingLeftRefs.current[i]?.setAttribute('ry', (3.4 * flap).toFixed(2))
        wingRightRefs.current[i]?.setAttribute('ry', (3.4 * flap).toFixed(2))

        const cargoColor = bee.direction === 'collect' ? '#f59e0b' : '#10b981'
        cargoRefs.current[i]?.setAttribute('fill', cargoColor)

        const curveSpan = Math.max(100, Math.abs(curve.x3 - curve.x0))
        const trailStep = 0.055 * Math.min(1, 130 / curveSpan)
        const offsets = [trailStep, trailStep * 2, trailStep * 3]
        for (let k = 0; k < offsets.length; k++) {
          const trailEl = trailRefs.current[i]?.[k]
          if (!trailEl) continue
          const trailProg = bee.progress - offsets[k]
          if (trailProg <= 0.01 || trailProg >= 0.99) {
            trailEl.setAttribute('opacity', '0')
            continue
          }
          const trailEased = easeInOutSine(trailProg)
          const tt = bee.direction === 'collect' ? trailEased : 1 - trailEased
          const tpt = evalCubicPoint(curve, tt)
          trailEl.setAttribute('cx', tpt.x.toFixed(2))
          trailEl.setAttribute('cy', tpt.y.toFixed(2))
          trailEl.setAttribute('fill', cargoColor)
          trailEl.setAttribute('opacity', ((0.55 - k * 0.16) * Math.min(bee.progress * 6, 1)).toFixed(3))
        }
      }

      if (hasWork) {
        rafIdRef.current = requestAnimationFrame(tick)
      } else {
        rafIdRef.current = 0
      }
    }

    rafIdRef.current = requestAnimationFrame(tick)
  }, [clearVisualSprites])

  const spawnBee = useCallback(
    (clientIdx: number, direction: BeeDirection, speed = 0.62) => {
      if (!activeRef.current || reducedMotionRef.current) return
      if (direction === 'collect') {
        nodePulseValuesRef.current[clientIdx] = 0.85
        nodePulseColorsRef.current[clientIdx] = '#f59e0b'
      } else {
        hivePulseRef.current = 0.85
      }
      if (beesRef.current.length >= MAX_CONCURRENT_BEES) {
        beesRef.current.shift()
      }
      beesRef.current.push({
        clientIdx,
        direction,
        progress: 0.01,
        speed,
        wingPhase: Math.random() * Math.PI * 2,
      })
      ensureRunning()
    },
    [ensureRunning],
  )

  // Consume newly arrived real-time capture / injection events
  useEffect(() => {
    const fresh = liveEvents.filter((evt) => evt.seq > lastSeqRef.current)
    if (fresh.length === 0) return
    lastSeqRef.current = fresh[fresh.length - 1].seq

    const clientIds = layoutsRef.current.map((item) => item.client.id)
    let latestInfo: { label: string; direction: BeeDirection; detail?: string } | null = null

    for (const evt of fresh.slice(-MAX_CONCURRENT_BEES)) {
      const resolved = resolveSwarmClientId(evt.clientId, clientIds)
      if (!resolved) continue
      const idx = layoutsRef.current.findIndex((item) => item.client.id === resolved)
      if (idx < 0) continue
      spawnBee(idx, evt.direction, 0.64)
      latestInfo = {
        label: layoutsRef.current[idx].client.label,
        direction: evt.direction,
        detail: evt.detail,
      }
    }

    if (latestInfo) {
      setLastActivity(latestInfo)
    }
  }, [liveEvents, spawnBee])

  // Sustained real-time bee flights while any client is actively running in live status
  useEffect(() => {
    if (!active || reducedMotion || resolvedActiveSourceIds.size === 0) return

    const dispatchActive = () => {
      if (!activeRef.current || document.visibilityState !== 'visible') return
      const curLayouts = layoutsRef.current
      let stagger = 0
      for (let idx = 0; idx < curLayouts.length; idx++) {
        if (!resolvedActiveSourceIds.has(curLayouts[idx].client.id)) continue
        const targetIdx = idx
        if (stagger === 0) {
          spawnBee(targetIdx, 'collect', 0.6)
        } else {
          window.setTimeout(() => {
            if (activeRef.current) spawnBee(targetIdx, 'collect', 0.6)
          }, stagger)
        }
        stagger += 220
      }
    }

    dispatchActive()
    const timer = window.setInterval(dispatchActive, ACTIVE_SOURCE_CADENCE_MS)
    return () => window.clearInterval(timer)
  }, [active, reducedMotion, resolvedActiveSourceIds, spawnBee])

  // Clean up any running RAF when hidden or unmounted
  useEffect(() => {
    if (!active && rafIdRef.current !== 0) {
      cancelAnimationFrame(rafIdRef.current)
      rafIdRef.current = 0
      beesRef.current = []
      clearVisualSprites()
    }
  }, [active, clearVisualSprites])

  useEffect(() => {
    return () => {
      if (rafIdRef.current !== 0) {
        cancelAnimationFrame(rafIdRef.current)
        rafIdRef.current = 0
      }
    }
  }, [])

  // Manual one-shot preview flight (never loops)
  const handleTestFlight = () => {
    const curLayouts = layoutsRef.current
    if (curLayouts.length === 0) return
    let idx = effectiveSelectedId
      ? curLayouts.findIndex((item) => item.client.id === effectiveSelectedId)
      : curLayouts.findIndex((item) => item.client.captureReady || item.client.distributeReady)
    if (idx < 0) idx = 0
    const client = curLayouts[idx].client
    if (client.captureReady) spawnBee(idx, 'collect', 0.68)
    if (client.distributeReady) {
      window.setTimeout(() => {
        if (activeRef.current) spawnBee(idx, 'distribute', 0.68)
      }, client.captureReady ? 420 : 0)
    }
    if (!client.captureReady && !client.distributeReady) {
      spawnBee(idx, 'collect', 0.68)
    }
  }

  if (clients.length === 0) {
    return (
      <div className="rounded-lg border border-dashed border-gray-200 bg-gray-50/70 px-4 py-6 text-center text-xs text-gray-500 dark:border-gray-700 dark:bg-gray-900/30 dark:text-gray-400">
        {t('memory.swarm.loading')}
      </div>
    )
  }

  return (
    <div className="overflow-hidden rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)]">
      {/* Real-time Legend + Live Trigger Status */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-3.5 py-2">
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs">
          <span className="inline-flex items-center gap-1.5 font-medium text-[var(--app-text)]">
            <span className="h-2 w-2 rounded-full bg-amber-500" aria-hidden="true" />
            <span>{t('memory.swarm.legendCollect', { count: captureCount, total: clients.length })}</span>
          </span>
          <span className="inline-flex items-center gap-1.5 font-medium text-[var(--app-text)]">
            <span className="h-2 w-2 rounded-full bg-emerald-500" aria-hidden="true" />
            <span>{t('memory.swarm.legendDistribute', { count: distributeCount, total: clients.length })}</span>
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-2 text-[11px]">
          <span className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 ${
            activeSourceLabels.length > 0
              ? 'border-amber-500/40 bg-amber-500/10 text-amber-700 dark:text-amber-300'
              : 'border-[var(--app-stroke)] bg-[var(--app-layer)] text-[var(--app-secondary)]'
          }`}>
            <Radio
              size={11}
              className={
                activeSourceLabels.length > 0
                  ? 'animate-pulse text-amber-500 motion-reduce:animate-none'
                  : lastActivity
                    ? lastActivity.direction === 'collect'
                      ? 'text-amber-500'
                      : 'text-emerald-500'
                    : 'text-[var(--app-secondary)]'
              }
            />
            {activeSourceLabels.length > 0 ? (
              <span>{t('memory.swarm.liveCapturing', { clients: activeSourceLabels.join('、') })}</span>
            ) : lastActivity ? (
              <span>
                {lastActivity.direction === 'collect'
                  ? t('memory.swarm.lastCollect', { client: lastActivity.label })
                  : t('memory.swarm.lastDistribute', {
                      client: lastActivity.label,
                      tool: lastActivity.detail ?? '',
                    })}
              </span>
            ) : (
              <span>{t('memory.swarm.standby')}</span>
            )}
          </span>

          {!reducedMotion && (
            <button
              type="button"
              onClick={handleTestFlight}
              title={t('memory.swarm.testFlightTitle')}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-0.5 font-medium text-[var(--app-secondary)] transition-colors hover:border-amber-500/60 hover:text-[var(--app-text)] cursor-pointer"
            >
              <Play size={10} />
              <span>{t('memory.swarm.testFlight')}</span>
            </button>
          )}
        </div>
      </div>

      {/* Live Bee Foraging & Distribution SVG Canvas */}
      <div className="px-2 py-2.5 sm:px-4">
        <div ref={stageRef} className="w-full">
        <svg
          viewBox={`0 0 ${viewWidth} ${viewHeight}`}
          className="mx-auto block h-auto w-full select-none"
          style={{ maxWidth: `${MAX_VIEW_WIDTH}px` }}
          role="img"
          aria-label={t('memory.swarm.ariaLabel')}
        >
          {/* Subtle decorative honeycomb lattice around central hub */}
          <g stroke="var(--app-stroke)" strokeWidth="1" fill="none" opacity="0.9">
            {[
              [centerX, centerY - 68],
              [centerX - 52, centerY - 36],
              [centerX + 52, centerY - 36],
              [centerX - 52, centerY + 36],
              [centerX + 52, centerY + 36],
              [centerX, centerY + 68],
            ].map(([cx, cy], idx) => (
              <polygon
                key={idx}
                points={`${cx},${cy - 30} ${cx + 26},${cy - 15} ${cx + 26},${cy + 15} ${cx},${cy + 30} ${cx - 26},${cy + 15} ${cx - 26},${cy - 15}`}
              />
            ))}
          </g>

          {/* Flight curves */}
          {layouts.map((item) => {
            const isSelected = item.client.id === effectiveSelectedId
            const isLiveActive = resolvedActiveSourceIds.has(item.client.id)
            const hasActiveLink = item.client.captureReady || item.client.distributeReady
            const strokeColor = isLiveActive || isSelected
              ? '#f59e0b'
              : hasActiveLink
                ? 'var(--app-secondary)'
                : 'var(--app-stroke)'
            return (
              <path
                key={item.client.id}
                d={item.curve.d}
                fill="none"
                stroke={strokeColor}
                strokeWidth={isLiveActive ? 2 : isSelected ? 1.8 : hasActiveLink ? 1.15 : 0.9}
                strokeDasharray={isSelected && !isLiveActive ? '4 4' : hasActiveLink ? undefined : '2 3'}
                opacity={isLiveActive || isSelected ? 0.95 : hasActiveLink ? 0.55 : 0.45}
              />
            )
          })}

          {/* Pollen / Payload trails */}
          {!reducedMotion &&
            Array.from({ length: MAX_CONCURRENT_BEES }).map((_, i) => (
              <g key={`trails-${i}`} pointerEvents="none">
                {[0, 1, 2].map((k) => (
                  <circle
                    key={k}
                    ref={(el) => {
                      trailRefs.current[i][k] = el
                    }}
                    r={2.0 - k * 0.45}
                    opacity="0"
                  />
                ))}
              </g>
            ))}

          {/* Central HiveDock Hub */}
          <g transform={`translate(${centerX}, ${centerY})`}>
            <polygon
              ref={hiveRippleRef}
              points="0,-68 59,-34 59,34 0,68 -59,34 -59,-34"
              fill="none"
              stroke="#f59e0b"
              strokeWidth="2"
              opacity="0"
              pointerEvents="none"
            />
            <polygon
              points="0,-66 57,-33 57,33 0,66 -57,33 -57,-33"
              fill="var(--app-surface)"
              stroke="#f59e0b"
              strokeWidth="1.8"
            />
            <polygon
              points="0,-54 47,-27 47,27 0,54 -47,27 -47,-27"
              fill="var(--app-accent-soft)"
              stroke="var(--app-stroke)"
              strokeWidth="1"
            />
            <image
              href={logoUrl}
              x="-20"
              y="-38"
              width="40"
              height="40"
              preserveAspectRatio="xMidYMid meet"
            />
            <text
              x="0"
              y="16"
              textAnchor="middle"
              fill="var(--app-text)"
              fontSize="12.5"
              fontWeight="700"
            >
              HiveDock
            </text>
            <text
              x="0"
              y="30"
              textAnchor="middle"
              fill="var(--app-secondary)"
              fontSize="8.5"
              fontWeight="600"
            >
              Hook · MCP
            </text>
          </g>

          {/* Real Client Nodes */}
          {layouts.map((item, idx) => {
            const { client, x, y, isLeft } = item
            const isSelected = client.id === effectiveSelectedId
            const isLiveActive = resolvedActiveSourceIds.has(client.id)
            const hasAny = client.captureReady || client.distributeReady
            const portX = isLeft ? nodeHalfW : -nodeHalfW
            const maxLabelChars = nodeHalfW >= 92 ? 24 : 18
            return (
              <g
                key={client.id}
                transform={`translate(${x}, ${y})`}
                onClick={() => toggleSelectClient(client.id)}
                onKeyDown={(event) => {
                  if (event.key === 'Enter' || event.key === ' ') {
                    event.preventDefault()
                    toggleSelectClient(client.id)
                  }
                }}
                role="button"
                tabIndex={0}
                aria-pressed={isSelected}
                aria-label={client.label}
                style={{ cursor: 'pointer' }}
              >
                <rect
                  x={-nodeHalfW}
                  y={-NODE_H / 2}
                  width={nodeHalfW * 2}
                  height={NODE_H}
                  rx="7"
                  fill={isSelected ? '#f59e0b' : 'var(--app-surface)'}
                  stroke={
                    isSelected
                      ? '#d97706'
                      : isLiveActive
                        ? '#f59e0b'
                        : hasAny
                          ? 'var(--app-control-stroke)'
                          : 'var(--app-stroke)'
                  }
                  strokeWidth={isSelected || isLiveActive ? 1.6 : 1}
                  opacity={isSelected || isLiveActive || hasAny ? 1 : 0.72}
                />
                <circle
                  cx={-nodeHalfW + 10}
                  cy="-4"
                  r="2.4"
                  fill={
                    client.captureReady
                      ? isSelected
                        ? '#1c1917'
                        : '#f59e0b'
                      : isSelected
                        ? '#78350f'
                        : 'var(--app-stroke)'
                  }
                />
                <circle
                  cx={-nodeHalfW + 10}
                  cy="4"
                  r="2.4"
                  fill={
                    client.distributeReady
                      ? isSelected
                        ? '#064e3b'
                        : '#10b981'
                      : isSelected
                        ? '#78350f'
                        : 'var(--app-stroke)'
                  }
                />
                <text
                  x="7"
                  y="4"
                  textAnchor="middle"
                  fill={isSelected ? '#1c1917' : 'var(--app-text)'}
                  fontSize="10.5"
                  fontWeight={isSelected ? '700' : '600'}
                >
                  {client.label.length > maxLabelChars ? `${client.label.slice(0, maxLabelChars - 1)}…` : client.label}
                </text>

                {/* Arrival / Departure halo at docking port */}
                <circle
                  ref={(el) => {
                    nodePulseRefs.current[idx] = el
                  }}
                  cx={portX}
                  cy="0"
                  r="3"
                  fill="none"
                  stroke="#10b981"
                  strokeWidth="1.6"
                  opacity="0"
                  pointerEvents="none"
                />
              </g>
            )
          })}

          {/* Event-Driven Worker Bees (hidden until a real capture/injection triggers) */}
          {!reducedMotion &&
            Array.from({ length: MAX_CONCURRENT_BEES }).map((_, i) => (
              <g
                key={`bee-${i}`}
                ref={(el) => {
                  beeGroupRefs.current[i] = el
                }}
                opacity="0"
                pointerEvents="none"
              >
                <ellipse
                  ref={(el) => {
                    wingLeftRefs.current[i] = el
                  }}
                  cx="-1"
                  cy="-4.8"
                  rx="4.2"
                  ry="2.8"
                  fill="#fff7e0"
                  fillOpacity="0.72"
                  stroke="#f59e0b"
                  strokeWidth="0.6"
                />
                <ellipse
                  ref={(el) => {
                    wingRightRefs.current[i] = el
                  }}
                  cx="-1"
                  cy="4.8"
                  rx="4.2"
                  ry="2.8"
                  fill="#fff7e0"
                  fillOpacity="0.72"
                  stroke="#f59e0b"
                  strokeWidth="0.6"
                />
                <polygon points="-8,0 -5.6,-1.5 -5.6,1.5" fill="#23170a" />
                <ellipse cx="0" cy="0" rx="6.2" ry="3.6" fill="#f7b32b" stroke="#23170a" strokeWidth="0.85" />
                <line x1="-2.4" y1="-3.1" x2="-2.4" y2="3.1" stroke="#23170a" strokeWidth="1.3" />
                <line x1="0.8" y1="-3.3" x2="0.8" y2="3.3" stroke="#23170a" strokeWidth="1.3" />
                <circle cx="4.8" cy="0" r="2.1" fill="#23170a" />
                <circle
                  ref={(el) => {
                    cargoRefs.current[i] = el
                  }}
                  cx="-4"
                  cy="0"
                  r="2"
                  fill="#f59e0b"
                />
              </g>
            ))}
        </svg>
        </div>
      </div>

      {/* Selected Client Live Inspector Strip */}
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2 border-t border-[var(--app-stroke)] bg-[var(--app-surface)] px-3.5 py-2.5 text-xs">
        {selectedClient ? (
          <>
            <span className="font-semibold text-[var(--app-text)]">{selectedClient.label}</span>

            <span className="inline-flex items-center gap-1.5 text-[var(--app-secondary)]">
              <Cpu size={13} className={selectedClient.captureReady ? 'text-amber-600 dark:text-amber-400' : 'text-gray-400'} />
              <span>{t('memory.swarm.capturePrefix')}</span>
              <span className={selectedClient.captureReady ? 'font-medium text-amber-700 dark:text-amber-300' : 'text-gray-400'}>
                {selectedClient.captureDetail}
              </span>
            </span>

            <span className="inline-flex items-center gap-1.5 text-[var(--app-secondary)]">
              <Sparkles size={13} className={selectedClient.distributeReady ? 'text-emerald-600 dark:text-emerald-400' : 'text-gray-400'} />
              <span>{t('memory.swarm.distributePrefix')}</span>
              <span className={selectedClient.distributeReady ? 'font-medium text-emerald-700 dark:text-emerald-300' : 'text-gray-400'}>
                {selectedClient.distributeDetail}
              </span>
            </span>
          </>
        ) : (
          <span className="text-[var(--app-secondary)]">{t('memory.swarm.selectHint')}</span>
        )}

        <div className="ml-auto flex items-center gap-3">
          {onOpenCapture && (
            <button
              type="button"
              onClick={onOpenCapture}
              className="inline-flex items-center gap-0.5 font-medium text-violet-600 hover:underline dark:text-violet-300 cursor-pointer"
            >
              {t('memory.swarm.configCapture')}
              <ChevronRight size={12} />
            </button>
          )}
          {onOpenInjection && (
            <button
              type="button"
              onClick={onOpenInjection}
              className="inline-flex items-center gap-0.5 font-medium text-violet-600 hover:underline dark:text-violet-300 cursor-pointer"
            >
              {t('memory.swarm.configInjection')}
              <ChevronRight size={12} />
            </button>
          )}
        </div>
      </div>
    </div>
  )
})
