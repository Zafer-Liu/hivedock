import { create } from 'zustand'
import { invoke } from '@tauri-apps/api/core'
import { selectActiveLetterId } from '../lib/annualLetterFormat'
import type { LlmProvider } from '../pages/LlmSettings'
import type {
  AnnualLetterFinished,
  AnnualLetterOverview,
  AnnualLetterProgress,
  AnnualLetterRecord,
  AnnualLetterStartResult,
  LetterFontMode,
} from '../types/annualLetter'

interface MemoryExtractionConfig {
  provider_id: string | null
}

const INVITE_KEY_PREFIX = 'annualLetter.invited.v1.'
const FONT_KEY = 'annualLetter.font.v2'

function readStoredFontMode(): LetterFontMode {
  try {
    const stored = window.localStorage.getItem(FONT_KEY)
    if (stored === 'serif' || stored === 'sans' || stored === 'handwriting') return stored
    return 'handwriting'
  } catch {
    return 'handwriting'
  }
}

function writeStoredFontMode(mode: LetterFontMode): void {
  try {
    window.localStorage.setItem(FONT_KEY, mode)
  } catch {
    // Ignore storage failures in restricted webviews.
  }
}

function createClientRunId(): string {
  const random = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2, 10)}`
  return `letter-run:${random}`
}

export function hasAnnualLetterBeenInvited(year: number): boolean {
  try {
    return window.localStorage.getItem(`${INVITE_KEY_PREFIX}${year}`) === '1'
  } catch {
    return false
  }
}

function markAnnualLetterInvited(year: number): void {
  try {
    window.localStorage.setItem(`${INVITE_KEY_PREFIX}${year}`, '1')
  } catch {
    // Ignore storage failures in restricted webviews.
  }
}

interface AnnualLetterState {
  selectedYear: number
  overview: AnnualLetterOverview | null
  selectedLetterId: string | null
  providers: LlmProvider[]
  selectedProviderId: string
  generating: boolean
  activeRunId: string | null
  progress: AnnualLetterProgress | null
  startedAtMs: number | null
  deliveredLetter: AnnualLetterRecord | null
  deliveryError: string | null
  inviteOpen: boolean
  readingLetter: AnnualLetterRecord | null
  sharingLetter: AnnualLetterRecord | null
  fontMode: LetterFontMode
  loadingOverview: boolean
  loadError: string | null

  loadOverview: (year?: number, preferredLetterId?: string | null) => Promise<AnnualLetterOverview | null>
  loadProviders: () => Promise<LlmProvider[]>
  setSelectedYear: (year: number) => void
  setSelectedLetterId: (id: string | null) => void
  setSelectedProviderId: (id: string) => void
  setFontMode: (mode: LetterFontMode) => void
  startGeneration: (year: number, language: string, providerId?: string) => Promise<boolean>
  cancelGeneration: () => Promise<void>
  deleteLetter: (id: string) => Promise<boolean>
  openInvite: () => void
  dismissInvite: (year: number) => void
  openReadingModal: (letter: AnnualLetterRecord) => void
  closeReadingModal: () => void
  openShareModal: (letter: AnnualLetterRecord) => void
  closeShareModal: () => void
  dismissDeliveryToast: () => void
  clearLoadError: () => void
  handleProgress: (progress: AnnualLetterProgress) => void
  handleFinished: (finished: AnnualLetterFinished) => void
}

let overviewSeq = 0
let inFlightOverviewYear: number | null = null
let inFlightOverviewPromise: Promise<AnnualLetterOverview | null> | null = null
const finishedRunIds = new Set<string>()

function rememberFinishedRunId(runId: string): void {
  if (!runId) return
  finishedRunIds.add(runId)
  if (finishedRunIds.size > 20) {
    const oldest = finishedRunIds.values().next().value
    if (oldest) finishedRunIds.delete(oldest)
  }
}

export const useAnnualLetterStore = create<AnnualLetterState>((set, get) => ({
  selectedYear: new Date().getFullYear(),
  overview: null,
  selectedLetterId: null,
  providers: [],
  selectedProviderId: '',
  generating: false,
  activeRunId: null,
  progress: null,
  startedAtMs: null,
  deliveredLetter: null,
  deliveryError: null,
  inviteOpen: false,
  readingLetter: null,
  sharingLetter: null,
  fontMode: readStoredFontMode(),
  loadingOverview: false,
  loadError: null,

  loadOverview: async (year, preferredLetterId) => {
    const targetYear = year ?? get().selectedYear
    if (preferredLetterId === undefined && inFlightOverviewPromise && inFlightOverviewYear === targetYear) {
      return inFlightOverviewPromise
    }
    const seq = ++overviewSeq
    set({ loadingOverview: true, loadError: null })
    const promise = (async (): Promise<AnnualLetterOverview | null> => {
      try {
        const data = await invoke<AnnualLetterOverview>('memory_annual_letter_overview', {
          year: targetYear,
        })
        if (seq !== overviewSeq) return null
        const activeRun = data.active_run
        const inFlight = Boolean(
          activeRun && !['done', 'cancelled', 'failed'].includes(activeRun.phase),
        )
        set((state) => ({
          overview: data,
          selectedYear: data.selected_year,
          selectedLetterId: selectActiveLetterId(
            data.letters,
            preferredLetterId !== undefined ? preferredLetterId : state.selectedLetterId,
          ),
          loadingOverview: false,
          ...(inFlight && activeRun
            ? {
                generating: true,
                activeRunId: activeRun.run_id,
                progress: activeRun,
                startedAtMs: state.startedAtMs ?? Date.now(),
              }
            : {}),
        }))
        return data
      } catch (error) {
        if (seq === overviewSeq) {
          set({ loadingOverview: false, loadError: String(error) })
        }
        return null
      } finally {
        if (inFlightOverviewYear === targetYear && seq === overviewSeq) {
          inFlightOverviewYear = null
          inFlightOverviewPromise = null
        }
      }
    })()
    if (preferredLetterId === undefined) {
      inFlightOverviewYear = targetYear
      inFlightOverviewPromise = promise
    }
    return promise
  },

  loadProviders: async () => {
    try {
      const [list, extraction] = await Promise.all([
        invoke<LlmProvider[]>('list_llm_providers'),
        invoke<MemoryExtractionConfig>('memory_extraction_config_get'),
      ])
      const ready = list.filter((p) => p.enabled && p.has_api_key && p.model.trim().length > 0)
      set((state) => {
        let nextId = state.selectedProviderId
        if (!nextId || !ready.some((p) => p.id === nextId)) {
          if (extraction.provider_id && ready.some((p) => p.id === extraction.provider_id)) {
            nextId = extraction.provider_id
          } else {
            nextId = ready[0]?.id ?? ''
          }
        }
        return { providers: ready, selectedProviderId: nextId }
      })
      return ready
    } catch {
      return get().providers
    }
  },

  setSelectedYear: (year) => {
    set({ selectedYear: year })
    void get().loadOverview(year, null)
  },

  setSelectedLetterId: (id) => set({ selectedLetterId: id }),

  setSelectedProviderId: (id) => set({ selectedProviderId: id }),

  setFontMode: (mode) => {
    writeStoredFontMode(mode)
    set({ fontMode: mode })
  },

  startGeneration: async (year, language, providerId) => {
    if (get().generating) return false
    const chosenProvider = providerId ?? get().selectedProviderId
    const runId = createClientRunId()
    set({
      generating: true,
      activeRunId: runId,
      progress: null,
      deliveryError: null,
      deliveredLetter: null,
      startedAtMs: Date.now(),
      inviteOpen: false,
    })
    try {
      const res = await invoke<AnnualLetterStartResult>('memory_annual_letter_start', {
        request: {
          year,
          provider_id: chosenProvider || null,
          language,
          run_id: runId,
        },
      })
      markAnnualLetterInvited(year)
      if (finishedRunIds.has(res.run_id)) {
        return true
      }
      set((state) => {
        if (state.activeRunId !== runId && state.activeRunId !== res.run_id) {
          return state
        }
        return {
          activeRunId: res.run_id,
          generating: true,
          progress: state.progress?.run_id === res.run_id
            ? state.progress
            : {
                run_id: res.run_id,
                year: res.year,
                phase: 'collecting',
                current_step: 0,
                total_steps: res.total_steps,
                month: null,
                period_label: null,
              },
        }
      })
      return true
    } catch (error) {
      if (get().activeRunId === runId) {
        set({
          generating: false,
          activeRunId: null,
          progress: null,
          startedAtMs: null,
          deliveryError: String(error),
        })
      }
      return false
    }
  },

  cancelGeneration: async () => {
    const runId = get().activeRunId
    if (!runId) return
    try {
      await invoke('memory_annual_letter_cancel', { runId })
    } catch {
      // Backend may already have finished.
    }
  },

  deleteLetter: async (id) => {
    try {
      await invoke('memory_annual_letter_delete', { id })
      const state = get()
      if (state.readingLetter?.id === id) set({ readingLetter: null })
      if (state.sharingLetter?.id === id) set({ sharingLetter: null })
      if (state.deliveredLetter?.id === id) set({ deliveredLetter: null })
      await get().loadOverview(state.selectedYear, state.selectedLetterId === id ? null : state.selectedLetterId)
      return true
    } catch (error) {
      set({ deliveryError: String(error) })
      return false
    }
  },

  openInvite: () => set({ inviteOpen: true }),

  dismissInvite: (year) => {
    markAnnualLetterInvited(year)
    set({ inviteOpen: false })
  },

  openReadingModal: (letter) => set({ readingLetter: letter, deliveredLetter: null }),

  closeReadingModal: () => set({ readingLetter: null }),

  openShareModal: (letter) => set({ sharingLetter: letter, deliveredLetter: null }),

  closeShareModal: () => set({ sharingLetter: null }),

  dismissDeliveryToast: () => set({ deliveredLetter: null, deliveryError: null }),

  clearLoadError: () => set({ loadError: null }),

  handleProgress: (progress) => {
    const state = get()
    if (state.activeRunId && state.activeRunId !== progress.run_id) return
    if (['done', 'cancelled', 'failed'].includes(progress.phase)) {
      set({ progress })
      return
    }
    set({
      generating: true,
      activeRunId: progress.run_id,
      progress,
      startedAtMs: state.startedAtMs ?? Date.now(),
    })
  },

  handleFinished: (finished) => {
    rememberFinishedRunId(finished.run_id)
    const state = get()
    if (state.activeRunId && state.activeRunId !== finished.run_id) return
    if (finished.status === 'done' && finished.letter) {
      const letter = finished.letter
      set({
        generating: false,
        activeRunId: null,
        progress: null,
        startedAtMs: null,
        deliveredLetter: letter,
        deliveryError: null,
        selectedYear: letter.year,
        selectedLetterId: letter.id,
      })
      void get().loadOverview(letter.year, letter.id)
      return
    }
    set({
      generating: false,
      activeRunId: null,
      progress: null,
      startedAtMs: null,
      deliveryError: finished.status === 'failed' ? (finished.error ?? 'Generation failed') : null,
    })
  },
}))
