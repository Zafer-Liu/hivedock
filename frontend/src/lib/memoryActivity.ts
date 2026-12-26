import type { TFunction } from 'i18next'
import type { MemoryInjectionLog } from '../types/memoryInjection'

const ns = 'memory.injection.'

// Older activity rows can fall back to a session key instead of a client name.
export function activityClient(name: string, t: TFunction) {
  return !name.trim() || /\b[\da-f]{16,}\b|[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}/i.test(name)
    ? t(`${ns}otherClient`) : name
}

// The audit summary is for logs, not UI copy. This also applies to old entries
// and archived payloads. Never filter the text of a user's actual memories.
export function memoryActivity(log: MemoryInjectionLog, t: TFunction) {
  const prompt = log.tool_name === 'prompt_inject'
  const hook = prompt || log.tool_name === 'session_start_inject'
  const label = hook ? t(prompt ? 'memory.injection.logL3' : 'memory.injection.logL2') : toolLabel(log.tool_name, t)
  if (!log.success) {
    return { label, message: t(log.summary === 'pending' || log.summary === 'unknown'
      ? 'memory.injection.unconfirmed' : 'memory.injection.incomplete'), text: null }
  }
  if (hook) {
    // A successful prompt without a payload is an unchanged turn, not an error.
    const message = prompt && log.detail == null ? t(`${ns}unchanged`)
      : t(prompt ? 'memory.injection.promptSent' : 'memory.injection.startSent')
    return { label, message, text: log.detail }
  }
  return { label, ...sharedContent(log, t) }
}

function toolLabel(tool: string, t: TFunction) {
  switch (tool) {
    case 'recall_memory': return t(`${ns}search`)
    case 'read_memory_evidence': return t(`${ns}readSource`)
    case 'get_user_profile': return t(`${ns}readProfile`)
    case 'list_memory_domains': return t(`${ns}listTopics`)
    case 'list_shared_skills': return t(`${ns}listSkills`)
    case 'read_shared_skill': return t(`${ns}readSkill`)
    case 'save_memory':
    case 'save_user_memory': return t(`${ns}saveMemory`)
    case 'forget_memory': return t(`${ns}forgetMemory`)
    default: return t(`${ns}sharedAccess`)
  }
}

function field(value: unknown, name: string): unknown {
  return value && typeof value === 'object' ? (value as Record<string, unknown>)[name] : undefined
}

function textField(value: unknown, name: string) {
  const text = field(value, name)
  return typeof text === 'string' ? text : ''
}

// Show the requested text, not the MCP envelope, trace IDs or access metadata.
// Older or truncated JSON is still available in the audit log.
function sharedContent(log: MemoryInjectionLog, t: TFunction) {
  const completed = { message: t(`${ns}completed`), text: '' }
  if (!log.detail) return completed
  let exchange: unknown
  try { exchange = JSON.parse(log.detail) } catch { return completed }
  const result = field(exchange, 'result')
  switch (log.tool_name) {
    case 'recall_memory':
    case 'list_memory_domains':
    case 'list_shared_skills': {
      const recall = log.tool_name === 'recall_memory'
      const items = field(result, recall ? 'memories' : log.tool_name === 'list_memory_domains' ? 'domains' : 'skills')
      if (!Array.isArray(items)) return completed
      const query = recall && textField(field(exchange, 'arguments'), 'query')
      const lines = items.map(item => recall ? textField(item, 'content')
        : [textField(item, 'name'), textField(item, 'description')].filter(Boolean).join(' · '))
      return {
        message: t(`${ns}returned`, { count: items.length }),
        text: [query && t(`${ns}searchQuery`, { query }), ...lines].filter(Boolean).join('\n\n'),
      }
    }
    case 'get_user_profile': return { ...completed, text: textField(result, 'profile') }
    case 'read_shared_skill': return { ...completed, text: textField(result, 'content') }
    case 'read_memory_evidence': {
      const count = field(result, 'returned_chars')
      return { message: typeof count === 'number' && count > 0
        ? t(`${ns}sourceRead`, { count }) : t(`${ns}noSource`), text: '' }
    }
    case 'save_memory':
    case 'save_user_memory': {
      const status = textField(result, 'status')
      const scope = textField(result, 'scope').toUpperCase() || 'L1'
      const content = textField(result, 'content') || textField(field(exchange, 'arguments'), 'content')
      const message = status === 'updated'
        ? t(`${ns}saveUpdated`, { scope })
        : status === 'deduplicated'
          ? t(`${ns}saveDeduplicated`, { scope })
          : status === 'pending_review'
            ? t(`${ns}savePending`, { scope })
            : t(`${ns}saveCreated`, { scope })
      return { message, text: content }
    }
    case 'forget_memory': {
      const status = textField(result, 'status')
      const deleted = textField(result, 'deleted_content') || textField(result, 'target_content')
      const reason = textField(result, 'reason')
      const message = status === 'pending_review'
        ? t(`${ns}forgetPending`)
        : t(`${ns}forgetDone`)
      return { message, text: [deleted, reason && `${t(`${ns}reasonPrefix`)}${reason}`].filter(Boolean).join('\n') }
    }
    default: return completed
  }
}
