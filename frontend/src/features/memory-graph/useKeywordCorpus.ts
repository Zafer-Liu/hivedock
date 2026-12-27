import { useEffect, useState } from 'react'
import type { MemoryItem } from '../../types/memory'
import type { KeywordCorpus } from './extractKeywords'
import { selectGraphMemories } from './selectGraphMemories'

const EMPTY_CORPUS: KeywordCorpus = { domains: new Map(), memoryById: new Map() }

interface KeywordResult {
  memories: MemoryItem[]
  revision: number
  longTermOnly: boolean
  corpus: KeywordCorpus | null
}

export function useKeywordCorpus(memories: MemoryItem[], active: boolean, revision: number, longTermOnly: boolean) {
  const [result, setResult] = useState<KeywordResult | null>(null)
  const sameFilter = result?.longTermOnly === longTermOnly
  const current = sameFilter && result.memories === memories && result.revision === revision

  useEffect(() => {
    if (!active || current) return
    let cancelled = false
    let worker: Worker | undefined
    const finish = (corpus: KeywordCorpus | null) => {
      if (cancelled) return
      setResult({ memories, revision, longTermOnly, corpus })
      worker?.terminate()
    }
    try {
      worker = new Worker(new URL('./keywordWorker.ts', import.meta.url), { type: 'module' })
      worker.onmessage = (event: MessageEvent<KeywordCorpus>) => finish(event.data)
      const fail = () => finish(null)
      worker.addEventListener('error', fail)
      worker.addEventListener('messageerror', fail)
      worker.postMessage(selectGraphMemories(memories, longTermOnly))
    } catch {
      finish(null)
    }
    return () => {
      cancelled = true
      worker?.terminate()
    }
  }, [memories, active, revision, longTermOnly, current])

  // Keep the graph during a refresh, but never show results from a different filter.
  return {
    corpus: sameFilter && result.corpus ? result.corpus : EMPTY_CORPUS,
    loading: active && !current,
    failed: current && result.corpus === null,
  }
}
