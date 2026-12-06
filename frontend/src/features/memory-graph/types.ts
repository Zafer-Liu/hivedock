import type { MemoryDomainItem } from '../../types/memory'

export interface LobePalette {
  id: string
  primary: string
  glow: string
  ring: string
  badgeBg: string
  badgeText: string
}

export const UNCATEGORIZED_PALETTE: LobePalette = {
  id: 'slate',
  primary: '#94a3b8',
  glow: 'rgba(148, 163, 184, 0.34)',
  ring: 'rgba(203, 213, 225, 0.78)',
  badgeBg: 'bg-slate-500/15',
  badgeText: 'text-slate-300',
}

export const UNCATEGORIZED_ID = '__uncategorized__'

export interface EffectiveLobe {
  item: MemoryDomainItem
  palette: LobePalette
  slotIndex: number
}

export interface GraphNode {
  id: string
  kind: 'lobe' | 'keyword' | 'memory'
  label: string
  keyword?: string
  x: number
  y: number
  targetX: number
  targetY: number
  width: number
  height: number
  fontSize: number
  fontWeight: number
  radius?: number
  hexRadius?: number
  hexQ?: number
  hexR?: number
  fillRatio?: number
  colorIndex?: number
  labelWidth?: number
  showLabel?: boolean
  domainId: string
  domainItem: MemoryDomainItem
  memoryIds: string[]
  frequency: number
  searchTextLower: string
}

export interface KeywordEdge {
  id: string
  sourceId: string
  targetId: string
  kind: 'cooccurrence' | 'shared-keyword' | 'keyword-memory' | 'shared-memory'
  weight: number
}

export interface GhostHexCell {
  x: number
  y: number
}

export interface GraphCloudRegion {
  domainId: string
  colorIndex?: number
  x: number
  y: number
  width: number
  height: number
  cellRadius: number
  ghostCells: GhostHexCell[]
}

export interface GraphTopology {
  regions: GraphCloudRegion[]
  nodes: GraphNode[]
  edges: KeywordEdge[]
  nodeById: Map<string, GraphNode>
  keywordCount: number
  cloudCount: number
  totalCloudCount: number
  representedMemoryCount: number
  sampledMemoryCount: number
}

export interface GraphViewportController {
  zoomIn: () => void
  zoomOut: () => void
  resetCamera: () => void
  focusWorldPoint: (wx: number, wy: number, scale?: number) => void
  focusNodeById: (nodeId: string, scale?: number) => void
}
