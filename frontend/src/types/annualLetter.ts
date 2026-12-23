export type LetterPosterTheme = 'cream' | 'beeswax' | 'midnight'

export type LetterFontMode = 'handwriting' | 'serif' | 'sans'

export type AnnualLetterPhase =
  | 'collecting'
  | 'monthly'
  | 'recalling'
  | 'planning'
  | 'writing'
  | 'polishing'
  | 'saving'
  | 'done'
  | 'cancelled'
  | 'failed'

export interface AnnualLetterEvidenceSummary {
  total_year_l1: number
  sampled_l1: number
  custom_l1: number
  l2_snapshots: number
  has_l3_profile: boolean
  session_count: number
  active_days_count?: number
  agents: string[]
  top_domains: string[]
  period_digests: number
  served_model: string | null
  elapsed_ms: number | null
  input_tokens: number | null
  output_tokens: number | null
}

export interface AnnualLetterRecord {
  id: string
  year: number
  title: string
  content: string
  prompt: string
  provider_id: string
  provider_name: string
  model_name: string
  mode: string
  stage_count: number
  memory_count: number
  l2_snapshot_count: number
  has_l3_profile: boolean
  active_months: number[]
  evidence_summary: AnnualLetterEvidenceSummary
  created_at: string
}

export interface AnnualLetterSummary {
  id: string
  year: number
  title: string
  model_name: string
  provider_name: string
  created_at: string
  memory_count: number
}

export interface AnnualLetterMonthCount {
  month: number
  count: number
}

export interface AnnualLetterNamedCount {
  name: string
  count: number
}

export interface AnnualLetterYearOption {
  year: number
  l1_count: number
  custom_count: number
  l2_snapshot_count: number
  session_count: number
  active_days_count: number
  active_months: number[]
  letter_count: number
}

export interface AnnualLetterProgress {
  run_id: string
  year: number
  phase: AnnualLetterPhase
  current_step: number
  total_steps: number
  month: number | null
  period_label: string | null
}

export interface AnnualLetterFinished {
  run_id: string
  year: number
  status: 'done' | 'cancelled' | 'failed'
  letter: AnnualLetterRecord | null
  error: string | null
}

export interface AnnualLetterStartResult {
  run_id: string
  year: number
  total_steps: number
}

export interface AnnualLetterOverview {
  selected_year: number
  available_years: AnnualLetterYearOption[]
  year_l1_count: number
  custom_count: number
  l2_snapshot_count: number
  has_l3_profile: boolean
  session_count: number
  active_days_count: number
  connected_agent_count: number
  pending_session_count: number
  active_months: number[]
  month_counts: AnnualLetterMonthCount[]
  top_domains: AnnualLetterNamedCount[]
  agents: string[]
  recommended_mode: string
  estimated_stages: number
  letters: AnnualLetterRecord[]
  latest_letter_overall: AnnualLetterSummary | null
  active_run: AnnualLetterProgress | null
}
