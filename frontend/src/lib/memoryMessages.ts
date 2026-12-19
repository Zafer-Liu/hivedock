import type { TFunction } from 'i18next'
import type { MemoryRetrievalDiagnostics } from '../types/memory'

export function retrievalStatusKey(info: MemoryRetrievalDiagnostics | null) {
  const mode = info?.mode ?? ''
  if (mode === 'semantic_partial_index') return 'retrievalPartial'
  if (mode === 'hybrid') return 'retrievalReady'
  if (mode.startsWith('semantic')) return info?.local_keyword_candidates ? 'retrievalReady' : 'retrievalSemanticReady'
  if (mode === 'local_fallback_cold_index') return 'retrievalCold'
  if (mode === 'local_fallback_busy') return 'retrievalBusy'
  if (mode === 'local_fallback_budget') return 'retrievalTimeout'
  if (mode.startsWith('local_fallback')) return 'retrievalUnavailable'
  return 'recallTrace.unknown'
}

// For status/error text only. Do not run memory bodies, quotes, or queries
// through this formatter. Keep the original error for logging and recovery.
export function memoryMessage(message: string | null | undefined, t: TFunction) {
  const text = (message ?? '').trim().replace(/[（(](?:\d+\s*(?:字符|characters?)\s*[,，]\s*)?(?:指纹|fingerprint)\s*[:：]?\s*[\da-f]+[）)]/gi, '').trim()
  if (!text) return t('memory.operationError')
  if (text === '自动重试 4 次后仍未成功，请检查模型服务或网络后再试。') return t('memory.reviewRetryExhausted')
  if (/no such (?:table|column)|database (?:is locked|disk image)|SQLITE_|sqlite error/i.test(text)) return t('memory.storageError')
  if (/\bHTTP\s*429\b|\brate_limit(?:ed|_exceeded)\b/i.test(text)) return t('memory.dreamingRateLimited')
  if (/\bHTTP\s*(401|403)\b|\binvalid_api_key\b/i.test(text)) return t('memory.modelAccessError')
  if (/\bHTTP\s*(408|504)\b|\brequest timed out\b/i.test(text)) return t('memory.modelTimeout')
  if (/\bHTTP\s*5\d\d\b/i.test(text)) return t('memory.dreamingHttpFailure')
  const internalId = /指纹|fingerprint|(?:request|trace|session|event)[_ -]?(?:id|key)\b|(?:请求|会话|追踪)\s*ID|local-l1:|\b[a-f0-9]{16,}\b|\b[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}\b/i
  const diagnostic = /^(?:\{|\[object Object\]|TypeError:)|\b(?:Bearer\s+|sk-)[\w-]+|https?:\/\/|\b[a-z0-9]+_[a-z0-9]+_[a-z0-9_]+\b/i
  if (internalId.test(text) || diagnostic.test(text)) return t('memory.operationError')
  return text
}

// Resolve references only in the model's explanation. The proposed edits and
// original conversations must remain verbatim, even if they contain IDs.
export function reviewExplanation(text: string, originals: readonly { id: string }[], t: TFunction) {
  return originals.reduce((result, item, index) => item.id.length >= 8 && result.includes(item.id)
    ? result.replaceAll(item.id, t('memory.dreamingSourceIndex', { number: index + 1 })) : result, text)
}

// Batch and single-conversation extraction return “event_key：reason”.
export function extractionFailure(reason: string, t: TFunction) {
  const separator = reason.indexOf('：')
  const message = separator > 0 && reason.slice(0, separator).includes(':') ? reason.slice(separator + 1) : reason
  return memoryMessage(message, t) || t('memory.pending.organizeOneFailed')
}
