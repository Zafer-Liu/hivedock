import { invoke } from '@tauri-apps/api/core'

export interface PricingRule {
  input: number
  output: number
  cache: number
}

type PricingRules = Record<string, PricingRule>
const LEGACY_KEY = 'usage-pricing-v1'
let pendingMigration: Promise<PricingRules> | undefined

function readLegacyRules(raw: string): PricingRules {
  try {
    const parsed: unknown = JSON.parse(raw)
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
    const rules: PricingRules = Object.create(null)
    for (const [key, entry] of Object.entries(parsed)) {
      if (!entry || typeof entry !== 'object' || Array.isArray(entry)) continue
      const { input, output, cache } = entry as Partial<PricingRule>
      if (typeof input === 'number' && typeof output === 'number' && typeof cache === 'number'
        && [input, output, cache].every(rate => Number.isFinite(rate) && rate >= 0)) {
        rules[key] = { input, output, cache }
      }
    }
    return rules
  } catch {
    return {}
  }
}

export async function loadUsagePricing(): Promise<PricingRules> {
  if (pendingMigration) return pendingMigration
  let raw: string | null = null
  try { raw = localStorage.getItem(LEGACY_KEY) } catch { /* The durable store still works. */ }
  if (raw === null) return invoke<PricingRules>('telemetry_usage_pricing_get')
  pendingMigration = invoke<PricingRules>('telemetry_usage_pricing_get', { legacy: readLegacyRules(raw) })
    .then(rules => {
      try { if (localStorage.getItem(LEGACY_KEY) === raw) localStorage.removeItem(LEGACY_KEY) } catch { /* Retrying is safe. */ }
      return rules
    })
    .finally(() => { pendingMigration = undefined })
  return pendingMigration
}

export function migrateUsagePricingOnStartup() {
  try {
    if (localStorage.getItem(LEGACY_KEY) !== null) void loadUsagePricing().catch(() => {})
  } catch { /* The usage page can still load durable rates later. */ }
}

export const saveUsageRate = (key: string, field: keyof PricingRule, rate: number) => (
  invoke<PricingRule>('telemetry_usage_pricing_set', { key, field, rate })
)
