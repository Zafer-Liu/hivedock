import { listen } from '@tauri-apps/api/event'

/** One refresh in flight and one trailing update. A user decision or the end
 * of a run always wins over a burst of page/group progress notifications. */
export function subscribeDreaming(load: (progressOnly: boolean) => Promise<void>) {
  let disposed = false
  let running = false
  let queued: 'progress' | 'full' | null = null
  let timer: number | undefined

  function dispatch() {
    timer = undefined
    if (disposed || running || !queued) return
    const progressOnly = queued === 'progress'
    queued = null
    running = true
    void load(progressOnly).finally(() => {
      running = false
      if (queued) schedule(queued === 'progress')
    })
  }

  function schedule(progressOnly: boolean) {
    if (disposed) return
    if (!progressOnly || queued !== 'full') queued = progressOnly ? 'progress' : 'full'
    if (running) return
    if (queued === 'full') {
      window.clearTimeout(timer)
      dispatch()
    } else if (timer === undefined) {
      // Throttle, don't debounce: a busy scanner must still paint progress.
      timer = window.setTimeout(dispatch, 350)
    }
  }

  const sub = listen<string | null>('memory-dreaming-updated', ({ payload }) => schedule(payload === 'progress'))
  void sub.then(() => schedule(false), () => schedule(false))
  return () => {
    disposed = true
    window.clearTimeout(timer)
    void sub.then(unlisten => unlisten(), () => {})
  }
}
