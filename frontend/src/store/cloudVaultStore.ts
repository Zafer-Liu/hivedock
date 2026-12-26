import { invoke } from '@tauri-apps/api/core'
import { create } from 'zustand'
import { useShallow } from 'zustand/react/shallow'

import type {
  CloudMcpConnState,
  CloudSyncReport,
  CloudVaultConnState,
  CloudVaultProbeResult,
  CloudVaultStatusView,
} from '../types/cloudVault'

let probeSeq = 0
let inFlightProbe: Promise<CloudVaultProbeResult | null> | null = null
let lastProbeAt = 0
const SILENT_COOLDOWN_MS = 5_000

export interface RunProbeOptions {
  silent?: boolean
  force?: boolean
  lightweight?: boolean
}

interface CloudVaultStore {
  status: CloudVaultStatusView | null
  statusLoaded: boolean
  probe: CloudVaultProbeResult | null
  probing: boolean
  syncing: 'idle' | 'syncing' | 'pulling'
  lastSyncReport: CloudSyncReport | null
  lastSyncError: string | null
  refreshStatus: () => Promise<CloudVaultStatusView | null>
  runProbe: (opts?: RunProbeOptions) => Promise<CloudVaultProbeResult | null>
  resetAfterSettingsSaved: () => Promise<void>
  syncNow: () => Promise<CloudSyncReport>
  pullNow: () => Promise<CloudSyncReport>
}

export function deriveCloudConnState(
  status: CloudVaultStatusView | null,
  probe: CloudVaultProbeResult | null,
  probing: boolean,
  lastSyncError: string | null,
  lastSyncReport: CloudSyncReport | null,
  statusLoaded = true,
): CloudVaultConnState {
  if (!status) {
    return (!statusLoaded || probing) ? 'checking' : 'unconfigured'
  }
  if (!status.configured) return 'unconfigured'
  if (!status.enabled) return 'disabled'
  if (probing && !probe) return 'checking'
  if (!probe) return 'checking'
  if (
    probe.state === 'online'
    && (status.conflicts > 0 || Boolean(lastSyncError) || (lastSyncReport?.errors.length ?? 0) > 0)
  ) {
    return 'degraded'
  }
  return probe.state
}

export function deriveCloudMcpState(
  status: CloudVaultStatusView | null,
  probe: CloudVaultProbeResult | null,
  probing: boolean,
  statusLoaded = true,
): CloudMcpConnState {
  if (!status) return (!statusLoaded || probing) ? 'checking' : 'unconfigured'
  if (!status.configured) return 'unconfigured'
  if (!status.enabled) return 'disabled'
  if (status.kind !== 'server' && !status.mcp_base_url) return 'unsupported'
  if (!probe) return 'checking'
  return probe.mcp.state
}

export const useCloudVaultStore = create<CloudVaultStore>((set, get) => ({
  status: null,
  statusLoaded: false,
  probe: null,
  probing: false,
  syncing: 'idle',
  lastSyncReport: null,
  lastSyncError: null,

  async refreshStatus() {
    try {
      const next = await invoke<CloudVaultStatusView>('cloud_vault_status')
      set((state) => {
        if (!next.configured || !next.enabled) {
          probeSeq += 1
          inFlightProbe = null
          lastProbeAt = 0
          return { status: next, statusLoaded: true, probe: null, probing: false, lastSyncError: null, lastSyncReport: null }
        }
        const targetChanged = state.status !== null
          && (
            state.status.kind !== next.kind
            || state.status.host !== next.host
            || state.status.base_url !== next.base_url
            || (state.status.mcp_base_url ?? null) !== (next.mcp_base_url ?? null)
          )
        if (targetChanged) {
          probeSeq += 1
          inFlightProbe = null
          lastProbeAt = 0
          return { status: next, statusLoaded: true, probe: null, probing: false, lastSyncError: null, lastSyncReport: null }
        }
        const syncRecovered = Boolean(
          next.last_sync_at
          && next.last_sync_at !== state.status?.last_sync_at
          && state.syncing === 'idle'
          && (!next.last_report || /错误\s*0\b/.test(next.last_report)),
        )
        if (syncRecovered && (state.lastSyncError || (state.lastSyncReport?.errors.length ?? 0) > 0)) {
          return { status: next, statusLoaded: true, lastSyncError: null, lastSyncReport: null }
        }
        return { status: next, statusLoaded: true }
      })
      return next
    } catch {
      set({ statusLoaded: true })
      return null
    }
  },

  async runProbe(opts) {
    if (!opts?.force && inFlightProbe) {
      return inFlightProbe
    }
    if (
      opts?.silent
      && !opts?.force
      && get().probe !== null
      && Date.now() - lastProbeAt < SILENT_COOLDOWN_MS
    ) {
      return get().probe
    }

    const prevProbe = get().probe
    const useLightweight = opts?.lightweight ?? (
      Boolean(opts?.silent)
      && !opts?.force
      && prevProbe?.mcp.state === 'online'
      && prevProbe.mcp.tools.length > 0
    )

    const seq = ++probeSeq
    if (!opts?.silent) set({ probing: true })

    const task = (async () => {
      try {
        const raw = useLightweight
          ? await invoke<CloudVaultProbeResult>('cloud_vault_probe', { lightweight: true })
          : await invoke<CloudVaultProbeResult>('cloud_vault_probe')
        if (seq !== probeSeq) return null
        let result: CloudVaultProbeResult = raw
        if (useLightweight && raw.mcp.state === 'online' && raw.mcp.tools.length === 0) {
          const serverUnchanged = (
            prevProbe?.base_url === raw.base_url
            && prevProbe.mcp.state === 'online'
            && prevProbe.server_version === raw.server_version
            && prevProbe.mcp.semantic_search_enabled === raw.mcp.semantic_search_enabled
            && prevProbe.mcp.oauth_enabled === raw.mcp.oauth_enabled
          )
          if (serverUnchanged && prevProbe) {
            result = {
              ...raw,
              mcp: {
                ...raw.mcp,
                server_name: prevProbe.mcp.server_name,
                server_version: prevProbe.mcp.server_version,
                protocol_version: prevProbe.mcp.protocol_version,
                tools: prevProbe.mcp.tools,
              },
            }
          } else {
            const refreshed = await invoke<CloudVaultProbeResult>('cloud_vault_probe')
            if (seq !== probeSeq) return null
            result = refreshed
          }
        }
        set({ probe: result, probing: false })
        lastProbeAt = Date.now()
        return result
      } catch (error) {
        if (seq !== probeSeq) return null
        set((state) => ({
          probing: false,
          probe: state.status?.configured && state.status.enabled
            ? {
                state: 'offline',
                kind: state.status.kind,
                host: state.status.host,
                base_url: state.status.base_url,
                latency_ms: null,
                server_version: null,
                cloud_mcp_enabled: null,
                cloud_mcp_decrypt_ok: null,
                checked_at: new Date().toISOString(),
                error: String(error),
                steps: [],
                mcp: {
                  state: (state.status.kind === 'server' || state.status.mcp_base_url) ? 'offline' : 'unsupported',
                  endpoint: state.status.mcp_base_url
                    ? `${state.status.mcp_base_url}/mcp`
                    : (state.status.kind === 'server' && state.status.base_url
                        ? `${state.status.base_url}/mcp`
                        : null),
                  server_name: null,
                  server_version: null,
                  protocol_version: null,
                  latency_ms: null,
                  tools: [],
                  error: String(error),
                  semantic_search_enabled: null,
                  oauth_enabled: null,
                },
              }
            : null,
        }))
        lastProbeAt = Date.now()
        return null
      } finally {
        if (seq === probeSeq) {
          inFlightProbe = null
          set((state) => (state.probing ? { probing: false } : state))
        }
      }
    })()

    inFlightProbe = task
    return task
  },

  async resetAfterSettingsSaved() {
    probeSeq += 1
    inFlightProbe = null
    lastProbeAt = 0
    set({
      probe: null,
      probing: false,
      lastSyncError: null,
      lastSyncReport: null,
    })
    const next = await get().refreshStatus()
    if (next?.configured && next.enabled) {
      void get().runProbe({ force: true })
    }
  },

  async syncNow() {
    set({ syncing: 'syncing', lastSyncError: null })
    try {
      const report = await invoke<CloudSyncReport>('cloud_vault_sync')
      set({ syncing: 'idle', lastSyncReport: report, lastSyncError: null })
      await get().refreshStatus()
      void get().runProbe({ silent: true, force: true })
      return report
    } catch (error) {
      const message = String(error)
      set({ syncing: 'idle', lastSyncError: message })
      await get().refreshStatus()
      void get().runProbe({ silent: true, force: true })
      throw error
    }
  },

  async pullNow() {
    set({ syncing: 'pulling', lastSyncError: null })
    try {
      const report = await invoke<CloudSyncReport>('cloud_vault_pull')
      set({ syncing: 'idle', lastSyncReport: report, lastSyncError: null })
      await get().refreshStatus()
      void get().runProbe({ silent: true, force: true })
      return report
    } catch (error) {
      const message = String(error)
      set({ syncing: 'idle', lastSyncError: message })
      await get().refreshStatus()
      void get().runProbe({ silent: true, force: true })
      throw error
    }
  },
}))

export function useCloudVaultFields<const K extends keyof CloudVaultStore>(
  ...keys: K[]
): Pick<CloudVaultStore, K> {
  return useCloudVaultStore(useShallow((state) => {
    const selected = {} as Pick<CloudVaultStore, K>
    for (const key of keys) selected[key] = state[key]
    return selected
  }))
}
