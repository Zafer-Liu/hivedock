export type VaultKind = 'server' | 'webdav' | 's3' | 'baidu'

export type CloudVaultConnState =
  | 'unconfigured'
  | 'disabled'
  | 'checking'
  | 'online'
  | 'degraded'
  | 'auth_error'
  | 'offline'

export type CloudProbeStepStatus = 'ok' | 'warn' | 'error' | 'skipped'

export interface CloudProbeStep {
  id: 'connectivity' | 'auth' | 'mcp' | string
  status: CloudProbeStepStatus
  detail: string | null
}

export type CloudMcpConnState =
  | 'unconfigured'
  | 'disabled'
  | 'checking'
  | 'online'
  | 'zero_knowledge'
  | 'unsupported'
  | 'auth_error'
  | 'offline'

export interface CloudMcpProbe {
  state: CloudMcpConnState
  endpoint: string | null
  server_name: string | null
  server_version: string | null
  protocol_version: string | null
  latency_ms: number | null
  tools: string[]
  error: string | null
  semantic_search_enabled?: boolean | null
  oauth_enabled?: boolean | null
}

export interface CloudVaultProbeResult {
  state: CloudVaultConnState
  kind: VaultKind
  host: string | null
  base_url: string | null
  latency_ms: number | null
  server_version: string | null
  cloud_mcp_enabled: boolean | null
  cloud_mcp_decrypt_ok: boolean | null
  checked_at: string
  error: string | null
  steps: CloudProbeStep[]
  mcp: CloudMcpProbe
}

export interface CloudVaultStatusView {
  configured: boolean
  enabled: boolean
  kind: VaultKind
  host: string | null
  base_url: string | null
  mcp_base_url?: string | null
  dirty: number
  conflicts: number
  last_sync_at: string | null
  last_report: string | null
  auto_interval_min: number
}

export interface CloudConflict {
  object_key: string
  object_kind: 'l1' | 'l2' | 'l3'
  base_content: string | null
  local_content: string | null
  remote_content: string | null
  local_updated_at: string | null
  remote_updated_at: string | null
}

export interface CloudSyncReport {
  pushed: number
  pulled: number
  skipped: number
  conflicts: number
  usage_imported: number
  errors: string[]
}

export interface CloudMobileCredentials {
  mcp_url: string | null
  rest_context_url: string | null
  oauth_client_id: string | null
  oauth_client_secret: string | null
  pat: string | null
}
