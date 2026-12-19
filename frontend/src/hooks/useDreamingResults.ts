import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import type { DreamHealth } from '../types/memory'

type Snapshot<T> = { value: T | null; error: string | null }

// Keep just the last snapshot in the mounted panel. Progress events can arrive
// faster than a read. Show the first response and coalesce all later requests
// into one follow-up rather than continually invalidating useful responses.
function useSnapshot<T>(enabled: boolean, key: string | null, revision: string,
  load: (key: string | null) => Promise<Snapshot<T>>) {
  const [last, setLast] = useState<(Snapshot<T> & { key: string | null }) | null>(null)
  const flight = useRef<Promise<void> | null>(null)
  useEffect(() => {
    if (!enabled) return
    let superseded = false
    async function enqueue() {
      // Always yield once so StrictMode's setup/cleanup issues only one read.
      await flight.current
      if (superseded) return
      const task = load(key).then(
        result => setLast({ ...result, key }),
        cause => setLast({ key, value: null, error: String(cause) }),
      )
      flight.current = task
      await task
      if (flight.current === task) flight.current = null
    }
    void enqueue()
    return () => { superseded = true }
  }, [enabled, key, revision, load])
  // A delayed result is never shown under another run's date.
  return last?.key === key ? last : null
}

const readHealth = (dreamId: string | null) => invoke<DreamHealth>('memory_dreaming_health', { dreamId, deferPending: true })
async function loadReport(dreamId: string | null): Promise<Snapshot<DreamHealth>> {
  try {
    const value = await readHealth(dreamId)
    if ((value.run?.id ?? null) !== dreamId) throw new Error('Dreaming: unexpected run ID')
    return { value, error: null }
  } catch (cause) {
    // Keep independent library statistics when a deleted or damaged run fails.
    const value = dreamId ? await readHealth(null).catch(() => null) : null
    return { value, error: String(cause) }
  }
}

async function loadCount(): Promise<Snapshot<number>> {
  return { value: await invoke<number>('memory_dreaming_pending_count'), error: null }
}

export function useDreamingReport(visible: boolean, dreamId: string | null, revision: string) {
  return useSnapshot(visible, dreamId, revision, loadReport)
}

export function useDreamingPending(visible: boolean, libraryWindow: string, revision: string) {
  // A completed run can change the backlog drastically. Do not briefly put
  // the pre-run number back on screen while the fresh count is queued.
  return useSnapshot(visible, libraryWindow, revision, loadCount)
}
