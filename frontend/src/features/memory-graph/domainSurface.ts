export interface DomainSurface {
  light: string
  dark: string
  strokeLight: string
  strokeDark: string
  marker: string
  coreLight: string
  coreDark: string
  cellLight: string
  cellDark: string
  hiveMarker: string
  hiveCoreLight: string
  hiveCoreDark: string
  hiveCellLight: string
  hiveCellDark: string
  hiveStrokeLight: string
  hiveStrokeDark: string
}

// Quiet, distinct category surfaces; labels, rather than color alone, identify every domain.
const DOMAIN_SURFACES: readonly DomainSurface[] = [
  {
    // Slot 0: Fluent Azure / Hive Wildflower Honey Gold
    light: '#eaf2fb', dark: '#233041',
    strokeLight: '#bad0e8', strokeDark: '#425b78',
    marker: '#3b73b5',
    coreLight: '#cfe2f7', coreDark: '#2f4968',
    cellLight: '#f4f8fd', cellDark: '#202a37',
    hiveMarker: '#c48118',
    hiveCoreLight: '#f5d48e', hiveCoreDark: '#704d14',
    hiveCellLight: '#fcf4e1', hiveCellDark: '#2a2113',
    hiveStrokeLight: '#ddb977', hiveStrokeDark: '#755622',
  },
  {
    // Slot 1: Fluent Teal / Hive Sage Clover
    light: '#eaf5f2', dark: '#233632',
    strokeLight: '#bad9d0', strokeDark: '#3f6158',
    marker: '#3c8070',
    coreLight: '#cbe7de', coreDark: '#2d5249',
    cellLight: '#f3faf8', cellDark: '#1e2c29',
    hiveMarker: '#488267',
    hiveCoreLight: '#cbe2d2', hiveCoreDark: '#2d4f3f',
    hiveCellLight: '#f1f7f3', hiveCellDark: '#1c2821',
    hiveStrokeLight: '#aecbb6', hiveStrokeDark: '#456b56',
  },
  {
    // Slot 2: Fluent Iris / Hive Lavender Blossom
    light: '#f1ecf9', dark: '#30293d',
    strokeLight: '#d1c3e8', strokeDark: '#574870',
    marker: '#7c5ca6',
    coreLight: '#ded2f3', coreDark: '#46395c',
    cellLight: '#f8f5fc', cellDark: '#262130',
    hiveMarker: '#84609e',
    hiveCoreLight: '#e2cfec', hiveCoreDark: '#4e395d',
    hiveCellLight: '#f7f0fa', hiveCellDark: '#251e2c',
    hiveStrokeLight: '#c9b0d8', hiveStrokeDark: '#634b74',
  },
  {
    // Slot 3: Fluent Rose / Hive Rosehip Nectar
    light: '#f9edf0', dark: '#3b2930',
    strokeLight: '#e6c3cd', strokeDark: '#6a4654',
    marker: '#a85a73',
    coreLight: '#f0d0d9', coreDark: '#583744',
    cellLight: '#fcf5f7', cellDark: '#2c2025',
    hiveMarker: '#b36163',
    hiveCoreLight: '#efc7c4', hiveCoreDark: '#613536',
    hiveCellLight: '#faf0ef', hiveCellDark: '#2b1d1d',
    hiveStrokeLight: '#d9a8a4', hiveStrokeDark: '#734445',
  },
  {
    // Slot 4: Fluent Slate / Hive Slate Eucalyptus
    light: '#ecf2f5', dark: '#273339',
    strokeLight: '#c2d4dd', strokeDark: '#455b66',
    marker: '#4e7c8f',
    coreLight: '#d2e2ea', coreDark: '#354c57',
    cellLight: '#f4f8fa', cellDark: '#20292e',
    hiveMarker: '#547f86',
    hiveCoreLight: '#cce0e1', hiveCoreDark: '#2e4a4d',
    hiveCellLight: '#f1f7f7', hiveCellDark: '#1c2627',
    hiveStrokeLight: '#adc6c8', hiveStrokeDark: '#466669',
  },
  {
    // Slot 5: Fluent Ochre / Hive Buckwheat Amber
    light: '#f9f1e4', dark: '#3a3022',
    strokeLight: '#e4cfa9', strokeDark: '#685538',
    marker: '#b07b2c',
    coreLight: '#f3ddb5', coreDark: '#594422',
    cellLight: '#fcf8f0', cellDark: '#2b2419',
    hiveMarker: '#a8652b',
    hiveCoreLight: '#ecc6a0', hiveCoreDark: '#633c1b',
    hiveCellLight: '#faf1e8', hiveCellDark: '#291d13',
    hiveStrokeLight: '#d4a67d', hiveStrokeDark: '#734b28',
  },
]

export function getDomainSurface(domainId: string, colorIndex?: number): DomainSurface {
  if (colorIndex !== undefined && colorIndex >= 0) {
    return DOMAIN_SURFACES[colorIndex % DOMAIN_SURFACES.length]
  }
  let hash = 2166136261
  for (const character of domainId) hash = Math.imul(hash ^ character.codePointAt(0)!, 16777619)
  return DOMAIN_SURFACES[(hash >>> 0) % DOMAIN_SURFACES.length]
}

export interface ResolvedCellColors {
  cellFill: string
  keywordFill: string
  honeyCore: string
  stroke: string
  marker: string
}

export function resolveDomainCellColors(
  domainId: string,
  isDark: boolean,
  isHiveTheme: boolean,
  colorIndex?: number,
): ResolvedCellColors {
  const s = getDomainSurface(domainId, colorIndex)
  if (isHiveTheme) {
    return {
      cellFill: isDark ? s.hiveCellDark : s.hiveCellLight,
      keywordFill: isDark ? s.hiveCellDark : s.hiveCellLight,
      honeyCore: isDark ? s.hiveCoreDark : s.hiveCoreLight,
      stroke: isDark ? s.hiveStrokeDark : s.hiveStrokeLight,
      marker: s.hiveMarker,
    }
  }
  return {
    cellFill: isDark ? s.cellDark : s.cellLight,
    keywordFill: isDark ? s.dark : s.light,
    honeyCore: isDark ? s.coreDark : s.coreLight,
    stroke: isDark ? s.strokeDark : s.strokeLight,
    marker: s.marker,
  }
}
