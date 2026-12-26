import type {
  CloudMcpConnState,
  CloudVaultConnState,
  CloudVaultProbeResult,
  VaultKind,
} from '../types/cloudVault'

export interface CloudStateStyle {
  dot: string
  pill: string
  text: string
}

export function cloudStateStyle(state: CloudVaultConnState): CloudStateStyle {
  switch (state) {
    case 'online':
      return {
        dot: 'bg-emerald-500',
        pill: 'border-emerald-500/25 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300',
        text: 'text-emerald-700 dark:text-emerald-300',
      }
    case 'degraded':
      return {
        dot: 'bg-amber-500',
        pill: 'border-amber-500/30 bg-amber-500/10 text-amber-800 dark:text-amber-300',
        text: 'text-amber-800 dark:text-amber-300',
      }
    case 'auth_error':
    case 'offline':
      return {
        dot: 'bg-red-500',
        pill: 'border-red-500/25 bg-red-500/10 text-red-700 dark:text-red-300',
        text: 'text-red-700 dark:text-red-300',
      }
    case 'checking':
      return {
        dot: 'bg-blue-500 animate-pulse motion-reduce:animate-none',
        pill: 'border-blue-500/25 bg-blue-500/10 text-blue-700 dark:text-blue-300',
        text: 'text-blue-700 dark:text-blue-300',
      }
    case 'disabled':
    case 'unconfigured':
    default:
      return {
        dot: 'bg-gray-400',
        pill: 'border-[var(--app-stroke)] bg-[var(--app-layer)] text-[var(--app-secondary)]',
        text: 'text-[var(--app-secondary)]',
      }
  }
}

export function cloudMcpStateStyle(state: CloudMcpConnState): CloudStateStyle {
  switch (state) {
    case 'online':
      return {
        dot: 'bg-emerald-500',
        pill: 'border-emerald-500/25 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300',
        text: 'text-emerald-700 dark:text-emerald-300',
      }
    case 'zero_knowledge':
      return {
        dot: 'bg-amber-500',
        pill: 'border-amber-500/30 bg-amber-500/10 text-amber-800 dark:text-amber-300',
        text: 'text-amber-800 dark:text-amber-300',
      }
    case 'auth_error':
    case 'offline':
      return {
        dot: 'bg-red-500',
        pill: 'border-red-500/25 bg-red-500/10 text-red-700 dark:text-red-300',
        text: 'text-red-700 dark:text-red-300',
      }
    case 'checking':
      return {
        dot: 'bg-blue-500 animate-pulse motion-reduce:animate-none',
        pill: 'border-blue-500/25 bg-blue-500/10 text-blue-700 dark:text-blue-300',
        text: 'text-blue-700 dark:text-blue-300',
      }
    case 'unsupported':
    case 'disabled':
    case 'unconfigured':
    default:
      return {
        dot: 'bg-gray-400',
        pill: 'border-[var(--app-stroke)] bg-[var(--app-layer)] text-[var(--app-secondary)]',
        text: 'text-[var(--app-secondary)]',
      }
  }
}

export function cloudKindLabelKey(kind: VaultKind | undefined): string {
  switch (kind) {
    case 'webdav':
      return 'settings.cloudVault.kindWebdav'
    case 's3':
      return 'settings.cloudVault.kindS3'
    case 'baidu':
      return 'settings.cloudVault.kindBaidu'
    case 'server':
    default:
      return 'settings.cloudVault.kindServer'
  }
}

export function cloudMcpBadgeKey(
  kind: VaultKind | undefined,
  probe: CloudVaultProbeResult | null,
  hasExternalMcp = false,
): string {
  if (kind && kind !== 'server' && !hasExternalMcp && !probe?.mcp.endpoint) {
    return 'cloudVaultStatus.mcpUnsupported'
  }
  if (!probe) return 'cloudVaultStatus.mcpUnknown'
  if (probe.cloud_mcp_enabled === true && probe.cloud_mcp_decrypt_ok === true) {
    return 'cloudVaultStatus.mcpReady'
  }
  if (probe.cloud_mcp_enabled === true && probe.cloud_mcp_decrypt_ok === false) {
    return 'cloudVaultStatus.mcpMismatch'
  }
  if (probe.cloud_mcp_enabled === false) {
    return 'cloudVaultStatus.mcpZeroKnowledge'
  }
  return 'cloudVaultStatus.mcpUnknown'
}

export function mobileEndpoints(baseUrl: string | null | undefined): {
  mcpUrl: string
  contextUrl: string
} | null {
  if (!baseUrl) return null
  const clean = baseUrl.trim().replace(/\/+$/, '')
  if (!clean) return null
  return {
    mcpUrl: `${clean}/mcp`,
    contextUrl: `${clean}/memory/context?format=markdown`,
  }
}

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text)
    return true
  } catch {
    return false
  }
}
