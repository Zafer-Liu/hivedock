import type { KeywordCorpus, KeywordStat } from './extractKeywords'
import type { EffectiveLobe, GhostHexCell, GraphCloudRegion, GraphNode, GraphTopology, KeywordEdge } from './types'

const MAX_CLOUDS = 8
const WORDS_PER_CLOUD = 16
const FOCUSED_WORDS = 30
const MEMORIES_PER_CLOUD = 32
const FOCUSED_MEMORIES = 72
const MAX_KEYWORD_EDGES = 160
const MAX_EDGES = 640
const FONT_FAMILY = '"Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI", sans-serif'

// Flat-top hexagonal lattice parameters (world units).
export const HEX_LATTICE_RADIUS = 29
export const HEX_CELL_DRAW_RADIUS = 27.1
const SQRT3 = Math.sqrt(3)

const HEX_DIRS: readonly [number, number][] = [
  [1, 0],
  [1, -1],
  [0, -1],
  [-1, 0],
  [-1, 1],
  [0, 1],
]

interface AxialCoord {
  q: number
  r: number
}

interface Cluster {
  domain: EffectiveLobe
  words: KeywordStat[]
  keywords: GraphNode[]
  memories: GraphNode[]
  edges: KeywordEdge[]
  ghostCells: GhostHexCell[]
  x: number
  y: number
  minX: number
  maxX: number
  minY: number
  maxY: number
  width: number
  height: number
}

function axialKey(q: number, r: number): string {
  return `${q},${r}`
}

function axialToPixel(q: number, r: number, radius = HEX_LATTICE_RADIUS): { x: number; y: number } {
  return {
    x: radius * 1.5 * q,
    y: radius * SQRT3 * (r + q / 2),
  }
}

function hexDistance(aq: number, ar: number, bq: number, br: number): number {
  const dq = aq - bq
  const dr = ar - br
  return (Math.abs(dq) + Math.abs(dq + dr) + Math.abs(dr)) / 2
}

/** Deterministic concentric hexagonal spiral up to maxRing (inclusive). */
function buildHexSpiral(maxRing: number): AxialCoord[] {
  const coords: AxialCoord[] = [{ q: 0, r: 0 }]
  for (let ring = 1; ring <= maxRing; ring++) {
    let q = -ring
    let r = ring
    for (let dir = 0; dir < 6; dir++) {
      const [dq, dr] = HEX_DIRS[dir]
      for (let step = 0; step < ring; step++) {
        coords.push({ q, r })
        q += dq
        r += dr
      }
    }
  }
  return coords
}

const SPIRAL_COORDS = buildHexSpiral(10)

function compareWords(a: KeywordStat, b: KeywordStat): number {
  return b.memoryIds.size - a.memoryIds.size || b.frequency - a.frequency || a.key.localeCompare(b.key)
}

function measureLabel(label: string, size: number, weight: number, ctx: CanvasRenderingContext2D | null): number {
  if (ctx) {
    ctx.font = `${weight} ${size}px ${FONT_FAMILY}`
    return Math.ceil(ctx.measureText(label).width) + 14
  }
  return Array.from(label).reduce((sum, letter) => sum + (letter.charCodeAt(0) > 0xff ? size : size * 0.7), 14)
}

function memoryPreview(text: string): string {
  const plain = text.replace(/[#*`>~]/g, '').replace(/\s+/g, ' ').trim()
  return plain.length > 44 ? `${plain.slice(0, 44)}…` : plain
}

/** Find the closest unoccupied hex cell to primary (q, r), optionally pulled toward a secondary keyword. */
function findNearestFreeHex(
  occupied: Set<string>,
  primaryQ: number,
  primaryR: number,
  secondaryQ?: number,
  secondaryR?: number,
): AxialCoord {
  let best: AxialCoord | null = null
  let bestScore = Infinity
  for (const offset of SPIRAL_COORDS) {
    const q = primaryQ + offset.q
    const r = primaryR + offset.r
    if (occupied.has(axialKey(q, r))) continue
    const primaryDist = hexDistance(q, r, primaryQ, primaryR)
    const centerDist = hexDistance(q, r, 0, 0)
    const secondaryDist = secondaryQ !== undefined && secondaryR !== undefined
      ? hexDistance(q, r, secondaryQ, secondaryR)
      : 0
    // Keep memory cells tightly hugged to their keyword hub, biased toward shared keywords & compact combs.
    const score = primaryDist * 10 + secondaryDist * 3.5 + centerDist * 0.45
    if (score < bestScore) {
      bestScore = score
      best = { q, r }
      // Immediate neighbor touching both primary & secondary cannot be beaten.
      if (primaryDist === 1 && secondaryDist <= 1 && centerDist <= 2) break
    }
    if (best && primaryDist > 4 && offset.q * offset.q + offset.r * offset.r > 25) break
  }
  return best ?? { q: primaryQ, r: primaryR }
}

function buildCluster(
  cluster: Cluster,
  corpus: KeywordCorpus,
  maxCount: number,
  focused: boolean,
  ctx: CanvasRenderingContext2D | null,
) {
  const domainItem = cluster.domain.item
  const domainMemoryTotal = corpus.domains.get(domainItem.id)?.memoryIds.size ?? 0
  const occupied = new Set<string>()
  const keywordCoords: AxialCoord[] = []

  // Space keyword cells 1 hex apart (distance >= 2) when there are enough memories to weave between them.
  const minHubSpacing = domainMemoryTotal >= cluster.words.length * 2 ? 2 : 1

  cluster.keywords = cluster.words.map((word, index) => {
    let chosen: AxialCoord | null = null
    for (const spacing of [minHubSpacing, 1]) {
      for (const candidate of SPIRAL_COORDS) {
        if (occupied.has(axialKey(candidate.q, candidate.r))) continue
        const clear = keywordCoords.every((hub) => hexDistance(candidate.q, candidate.r, hub.q, hub.r) >= spacing)
        if (clear) {
          chosen = candidate
          break
        }
      }
      if (chosen) break
    }
    const coord = chosen ?? { q: index, r: 0 }
    occupied.add(axialKey(coord.q, coord.r))
    keywordCoords.push(coord)
    const { x, y } = axialToPixel(coord.q, coord.r)
    const fillRatio = maxCount <= 1
      ? 0.72
      : Math.max(0.28, Math.min(1, Math.log(word.memoryIds.size + 1) / Math.log(maxCount + 1)))

    return {
      id: `keyword:${JSON.stringify([domainItem.id, word.key])}`,
      kind: 'keyword',
      label: word.label,
      keyword: word.key,
      x,
      y,
      targetX: 0,
      targetY: 0,
      width: HEX_CELL_DRAW_RADIUS * 2,
      height: HEX_CELL_DRAW_RADIUS * SQRT3,
      radius: HEX_CELL_DRAW_RADIUS,
      hexRadius: HEX_CELL_DRAW_RADIUS,
      hexQ: coord.q,
      hexR: coord.r,
      fillRatio,
      colorIndex: cluster.domain.slotIndex,
      fontSize: 12,
      fontWeight: 600,
      labelWidth: measureLabel(word.label, 12, 600, ctx),
      showLabel: index < (focused ? 18 : 8),
      domainId: domainItem.id,
      domainItem,
      memoryIds: [...word.memoryIds],
      frequency: word.frequency,
      searchTextLower: `${word.key} ${domainItem.name}`.toLowerCase(),
    }
  })

  // Round-robin source sampling places each memory in the closest available interlocking hex cell.
  const limit = focused ? FOCUSED_MEMORIES : MEMORIES_PER_CLOUD
  const chosenMemories = new Set<string>()
  const cursors = cluster.keywords.map(() => 0)
  let added = true
  while (chosenMemories.size < limit && added) {
    added = false
    cluster.keywords.forEach((parent, index) => {
      if (chosenMemories.size >= limit) return
      let cursor = cursors[index]
      while (cursor < parent.memoryIds.length && chosenMemories.has(parent.memoryIds[cursor])) cursor++
      cursors[index] = cursor + 1
      const memoryId = parent.memoryIds[cursor]
      if (!memoryId) return
      const memory = corpus.memoryById.get(memoryId)
      if (!memory) return
      added = true
      chosenMemories.add(memoryId)

      const secondaryIndex = cluster.keywords.findIndex((candidate, candidateIndex) =>
        candidate.id !== parent.id && cluster.words[candidateIndex].memoryIds.has(memoryId))
      const secondary = secondaryIndex >= 0 ? cluster.keywords[secondaryIndex] : undefined

      const coord = findNearestFreeHex(
        occupied,
        parent.hexQ ?? 0,
        parent.hexR ?? 0,
        secondary?.hexQ,
        secondary?.hexR,
      )
      occupied.add(axialKey(coord.q, coord.r))
      const { x, y } = axialToPixel(coord.q, coord.r)
      const preview = memoryPreview(memory.memory)
      const node: GraphNode = {
        id: `memory:${JSON.stringify([domainItem.id, memoryId])}`,
        kind: 'memory',
        label: preview,
        x,
        y,
        targetX: 0,
        targetY: 0,
        width: HEX_CELL_DRAW_RADIUS * 2,
        height: HEX_CELL_DRAW_RADIUS * SQRT3,
        radius: HEX_CELL_DRAW_RADIUS,
        hexRadius: HEX_CELL_DRAW_RADIUS,
        hexQ: coord.q,
        hexR: coord.r,
        fillRatio: 0.25,
        colorIndex: cluster.domain.slotIndex,
        fontSize: 11,
        fontWeight: 400,
        labelWidth: measureLabel(preview, 11, 400, ctx),
        domainId: domainItem.id,
        domainItem,
        memoryIds: [memoryId],
        frequency: 0,
        searchTextLower: memory.memory.toLowerCase(),
      }
      cluster.memories.push(node)
      cluster.edges.push({
        id: `source:${node.id}`,
        sourceId: parent.id,
        targetId: node.id,
        kind: 'keyword-memory',
        weight: 1,
      })
      if (secondary) {
        cluster.edges.push({
          id: `source-secondary:${node.id}`,
          sourceId: secondary.id,
          targetId: node.id,
          kind: 'keyword-memory',
          weight: 1,
        })
      }
    })
  }

  // Generate subtle perimeter empty wax cells that fill concave notches so every comb has an authentic honeycomb silhouette.
  const neighborTouches = new Map<string, { q: number; r: number; count: number }>()
  for (const key of occupied) {
    const [qs, rs] = key.split(',')
    const q = Number(qs)
    const r = Number(rs)
    for (const [dq, dr] of HEX_DIRS) {
      const nq = q + dq
      const nr = r + dr
      const nKey = axialKey(nq, nr)
      if (occupied.has(nKey)) continue
      const existing = neighborTouches.get(nKey)
      if (existing) existing.count++
      else neighborTouches.set(nKey, { q: nq, r: nr, count: 1 })
    }
  }
  const minTouchesForGhost = occupied.size <= 5 ? 1 : 2
  const ghostCandidates = [...neighborTouches.values()]
    .filter((entry) => entry.count >= minTouchesForGhost)
    .sort((a, b) => b.count - a.count || hexDistance(a.q, a.r, 0, 0) - hexDistance(b.q, b.r, 0, 0))
    .slice(0, occupied.size <= 5 ? 6 : 18)

  const members = [...cluster.keywords, ...cluster.memories]
  // Re-center local cluster geometry around its visual midpoint.
  let minX = Infinity
  let maxX = -Infinity
  let minY = Infinity
  let maxY = -Infinity
  const halfW = HEX_CELL_DRAW_RADIUS
  const halfH = (HEX_CELL_DRAW_RADIUS * SQRT3) / 2
  for (const node of members) {
    minX = Math.min(minX, node.x - halfW)
    maxX = Math.max(maxX, node.x + halfW)
    minY = Math.min(minY, node.y - halfH)
    maxY = Math.max(maxY, node.y + halfH)
  }
  const rawGhosts = ghostCandidates.map((cell) => axialToPixel(cell.q, cell.r))
  for (const ghost of rawGhosts) {
    minX = Math.min(minX, ghost.x - halfW)
    maxX = Math.max(maxX, ghost.x + halfW)
    minY = Math.min(minY, ghost.y - halfH)
    maxY = Math.max(maxY, ghost.y + halfH)
  }
  const centerX = (minX + maxX) / 2
  const centerY = (minY + maxY) / 2
  for (const node of members) {
    node.x -= centerX
    node.y -= centerY
  }
  cluster.ghostCells = rawGhosts.map((ghost) => ({ x: ghost.x - centerX, y: ghost.y - centerY }))
  const headingWidth = measureLabel(domainItem.name, 16, 600, ctx) + 46
  cluster.width = Math.max(maxX - minX + 16, headingWidth)
  cluster.height = maxY - minY + 16
  cluster.minX = -cluster.width / 2
  cluster.maxX = cluster.width / 2
  cluster.minY = -cluster.height / 2
  cluster.maxY = cluster.height / 2
}

/** Build bounded hexagonal honeycomb communities of keyword cells and sampled source memories. */
export function buildGraphTopology(
  corpus: KeywordCorpus,
  domains: EffectiveLobe[],
  activeDomainId: string | null,
  searchQuery: string,
): GraphTopology {
  const query = searchQuery.trim().toLowerCase().normalize('NFKC')
  const ctx = typeof document === 'undefined' ? null : document.createElement('canvas').getContext('2d')
  const candidates = domains.flatMap((domain) => {
    const index = corpus.domains.get(domain.item.id)
    if (!index?.keywords.size || (activeDomainId && domain.item.id !== activeDomainId)) return []
    const domainMatches = `${domain.item.name} ${domain.item.description}`.toLowerCase().normalize('NFKC').includes(query)
    const words = [...index.keywords.values()]
      .filter((word) => !query || domainMatches || word.key.includes(query))
      .sort(compareWords)
    if (!words.length) return []
    return [{
      domain,
      words,
      keywords: [],
      memories: [],
      edges: [],
      ghostCells: [],
      x: 0,
      y: 0,
      minX: 0,
      maxX: 0,
      minY: 0,
      maxY: 0,
      width: 0,
      height: 0,
    } as Cluster]
  }).sort((a, b) => {
    const countA = corpus.domains.get(a.domain.item.id)!.memoryIds.size
    const countB = corpus.domains.get(b.domain.item.id)!.memoryIds.size
    return countB - countA || a.domain.item.id.localeCompare(b.domain.item.id)
  })

  const clusters = candidates.slice(0, MAX_CLOUDS)
  const wordLimit = activeDomainId ? FOCUSED_WORDS : WORDS_PER_CLOUD
  let maxCount = 1
  for (const cluster of clusters) {
    cluster.words = cluster.words.slice(0, wordLimit)
    for (const word of cluster.words) maxCount = Math.max(maxCount, word.memoryIds.size)
  }

  clusters.forEach((cluster) => {
    buildCluster(cluster, corpus, maxCount, Boolean(activeDomainId), ctx)
  })

  // Macro honeycomb arrangement: place largest comb in center, distribute surrounding combs evenly for widescreen balance.
  if (clusters.length > 1) {
    const center = clusters[0]
    center.x = 0
    center.y = 0
    const outerCount = clusters.length - 1
    const startAngle = outerCount === 4 ? -Math.PI / 4 : -Math.PI / 6
    for (let i = 1; i < clusters.length; i++) {
      const cluster = clusters[i]
      const angle = startAngle + ((i - 1) * (Math.PI * 2)) / outerCount
      const distX = ((center.width + cluster.width) / 2 + 78) * 1.12
      const distY = ((center.height + cluster.height) / 2 + 102) * 0.94
      cluster.x = Math.cos(angle) * distX
      cluster.y = Math.sin(angle) * distY
    }
  }

  // Pack comb bounds cleanly while leaving headroom for each comb's header pill.
  for (let pass = 0; pass < 56; pass++) {
    let moved = false
    for (let i = 0; i < clusters.length; i++) {
      for (let j = i + 1; j < clusters.length; j++) {
        const a = clusters[i]
        const b = clusters[j]
        const dx = b.x - a.x
        const dy = b.y - a.y
        const overlapX = (a.width + b.width) / 2 + 64 - Math.abs(dx)
        const overlapY = (a.height + b.height) / 2 + 96 - Math.abs(dy)
        if (overlapX <= 0 || overlapY <= 0) continue
        moved = true
        if (overlapX < overlapY * 1.45) {
          const push = (overlapX / 2 + 1) * (dx >= 0 ? 1 : -1)
          a.x -= push
          b.x += push
        } else {
          const push = (overlapY / 2 + 1) * (dy >= 0 ? 1 : -1)
          a.y -= push
          b.y += push
        }
      }
    }
    if (!moved) break
  }

  // Re-center macro layout so fit-to-window stays balanced.
  if (clusters.length > 0) {
    let minX = Infinity
    let maxX = -Infinity
    let minY = Infinity
    let maxY = -Infinity
    for (const cluster of clusters) {
      minX = Math.min(minX, cluster.x - cluster.width / 2)
      maxX = Math.max(maxX, cluster.x + cluster.width / 2)
      minY = Math.min(minY, cluster.y - cluster.height / 2)
      maxY = Math.max(maxY, cluster.y + cluster.height / 2)
    }
    const shiftX = (minX + maxX) / 2
    const shiftY = (minY + maxY) / 2
    for (const cluster of clusters) {
      cluster.x -= shiftX
      cluster.y -= shiftY
    }
  }

  const nodes: GraphNode[] = []
  const regions: GraphCloudRegion[] = []
  const edges: KeywordEdge[] = []
  const representedMemories = new Set<string>()
  const sampledMemories = new Set<string>()
  for (const cluster of clusters) {
    for (const node of [...cluster.memories, ...cluster.keywords]) {
      node.x = node.targetX = node.x + cluster.x
      node.y = node.targetY = node.y + cluster.y
      nodes.push(node)
      for (const id of node.memoryIds) representedMemories.add(id)
      if (node.kind === 'memory') sampledMemories.add(node.memoryIds[0])
    }
    regions.push({
      domainId: cluster.domain.item.id,
      colorIndex: cluster.domain.slotIndex,
      x: cluster.x,
      y: cluster.y,
      width: cluster.width,
      height: cluster.height,
      cellRadius: HEX_CELL_DRAW_RADIUS,
      ghostCells: cluster.ghostCells.map((ghost) => ({
        x: ghost.x + cluster.x,
        y: ghost.y + cluster.y,
      })),
    })
    const item = cluster.domain.item
    const headingWidth = measureLabel(item.name, 16, 600, ctx) + 42
    const heading: GraphNode = {
      id: `lobe:${item.id}`,
      kind: 'lobe',
      label: item.name,
      x: cluster.x,
      y: cluster.y - cluster.height / 2 - 28,
      targetX: cluster.x,
      targetY: cluster.y - cluster.height / 2 - 28,
      width: headingWidth,
      height: 30,
      fontSize: 16,
      fontWeight: 600,
      colorIndex: cluster.domain.slotIndex,
      showLabel: true,
      domainId: item.id,
      domainItem: item,
      memoryIds: [...corpus.domains.get(item.id)!.memoryIds],
      frequency: 0,
      searchTextLower: `${item.name} ${item.description}`.toLowerCase(),
    }
    nodes.push(heading)
    edges.push(...cluster.edges)
  }

  const keywordCandidates: KeywordEdge[] = []
  for (const cluster of clusters) {
    const nodesByMemory = new Map<string, number[]>()
    cluster.keywords.forEach((node, index) => {
      for (const id of node.memoryIds) {
        const list = nodesByMemory.get(id)
        if (list) list.push(index)
        else nodesByMemory.set(id, [index])
      }
    })
    const size = cluster.keywords.length
    const pairCounts = new Uint32Array(size * size)
    for (const list of nodesByMemory.values()) {
      for (let i = 0; i < list.length; i++) {
        for (let j = i + 1; j < list.length; j++) pairCounts[list[i] * size + list[j]]++
      }
    }
    for (let i = 0; i < size; i++) {
      for (let j = i + 1; j < size; j++) {
        const count = pairCounts[i * size + j]
        if (!count) continue
        const source = cluster.keywords[i]
        const target = cluster.keywords[j]
        keywordCandidates.push({
          id: JSON.stringify([source.id, target.id]),
          sourceId: source.id,
          targetId: target.id,
          kind: 'cooccurrence',
          weight: count,
        })
      }
    }
  }

  const byKeyword = new Map<string, GraphNode[]>()
  const byMemory = new Map<string, GraphNode[]>()
  for (const node of nodes) {
    const key = node.kind === 'keyword' ? node.keyword : node.kind === 'memory' ? node.memoryIds[0] : undefined
    if (!key) continue
    const map = node.kind === 'keyword' ? byKeyword : byMemory
    const group = map.get(key)
    if (group) group.push(node)
    else map.set(key, [node])
  }
  for (const groups of [byKeyword, byMemory]) {
    for (const group of groups.values()) {
      for (let i = 1; i < group.length; i++) {
        const source = group[i - 1]
        const target = group[i]
        keywordCandidates.push({
          id: `bridge:${JSON.stringify([source.id, target.id])}`,
          sourceId: source.id,
          targetId: target.id,
          kind: source.kind === 'keyword' ? 'shared-keyword' : 'shared-memory',
          weight: source.kind === 'keyword' ? Math.min(source.memoryIds.length, target.memoryIds.length) : 1,
        })
      }
    }
  }
  keywordCandidates.sort((a, b) =>
    Number(b.kind !== 'cooccurrence') - Number(a.kind !== 'cooccurrence') || b.weight - a.weight || a.id.localeCompare(b.id))
  const degree = new Map<string, number>()
  let addedEdges = 0
  for (const edge of keywordCandidates) {
    if (edges.length >= MAX_EDGES || addedEdges >= MAX_KEYWORD_EDGES) break
    const sourceDegree = degree.get(edge.sourceId) ?? 0
    const targetDegree = degree.get(edge.targetId) ?? 0
    if (sourceDegree >= 4 || targetDegree >= 4) continue
    edges.push(edge)
    addedEdges++
    degree.set(edge.sourceId, sourceDegree + 1)
    degree.set(edge.targetId, targetDegree + 1)
  }
  const kindOrder = { memory: 0, keyword: 1, lobe: 2 }
  nodes.sort((a, b) => kindOrder[a.kind] - kindOrder[b.kind])
  return {
    regions,
    nodes,
    edges,
    nodeById: new Map(nodes.map((node) => [node.id, node])),
    keywordCount: nodes.filter((node) => node.kind === 'keyword').length,
    cloudCount: clusters.length,
    totalCloudCount: candidates.length,
    representedMemoryCount: representedMemories.size,
    sampledMemoryCount: sampledMemories.size,
  }
}
