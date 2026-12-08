import { memo } from 'react'
import { useTranslation } from 'react-i18next'
import { Pencil, Star, Trash2 } from 'lucide-react'
import type { MemoryImportance, MemoryItem } from '../types/memory'
import { PLAZA_MEMORY_ID_PREFIX } from '../types/plaza'
import { MemoryMarkdown } from './MemoryMarkdown'
import { formatLocalDateTime } from '../lib/dateTime'

/** Shared L1 memory row card used by both MemoryCenter and OrganizedConversations. */
export const MemoryItemCard = memo(function MemoryItemCard({
  memory: m,
  ranking,
  pinDisabled,
  onPin,
  onEdit,
  onDelete,
}: {
  memory: MemoryItem
  ranking?: MemoryImportance
  pinDisabled: boolean
  onPin: (memoryId: string, pinned: boolean) => void
  onEdit: (item: MemoryItem) => void
  onDelete: (item: MemoryItem) => void
}) {
  const { t } = useTranslation()
  const level = ranking?.score == null ? null : ranking.score >= 70 ? 'high' : ranking.score >= 40 ? 'medium' : 'low'
  const pinLabel = ranking?.pinned ? t('memory.importanceUnpin') : t('memory.importancePin')
  return (
    <div className="rounded-md bg-gray-50 dark:bg-gray-700/50 border border-gray-200 dark:border-gray-600 px-3 py-2 [content-visibility:auto] [contain-intrinsic-size:auto_64px]">
      <div className="flex items-start gap-2">
        <MemoryMarkdown content={m.memory} className="flex-1 break-words" />
        <div className="flex shrink-0 gap-1">
          <button type="button" disabled={pinDisabled} onClick={() => { void onPin(m.id, !ranking?.pinned) }} className={`inline-flex h-7 w-7 items-center justify-center rounded hover:bg-amber-100 hover:text-amber-800 disabled:opacity-50 dark:hover:bg-amber-900/40 dark:hover:text-amber-200 ${ranking?.pinned ? 'text-amber-500' : 'text-gray-500 dark:text-gray-400'}`} title={pinLabel} aria-label={pinLabel}>
            <Star size={13} className={ranking?.pinned ? 'fill-current' : ''} />
          </button>
          <button type="button" onClick={() => onEdit(m)} className="inline-flex h-7 w-7 items-center justify-center rounded hover:bg-gray-200 dark:hover:bg-gray-600 text-gray-500 dark:text-gray-400" title={t('common.edit')} aria-label={t('common.edit')}>
            <Pencil size={13} />
          </button>
          <button type="button" onClick={() => onDelete(m)} className="ml-2 inline-flex h-7 w-7 items-center justify-center rounded hover:bg-red-100 dark:hover:bg-red-900/40 text-gray-500 dark:text-gray-400 hover:text-red-800 dark:hover:text-red-200" title={t('common.delete')} aria-label={t('common.delete')}>
            <Trash2 size={13} />
          </button>
        </div>
      </div>
      <div className="mt-0.5 flex flex-wrap items-center gap-2">
        {m.user_defined && (m.id.startsWith(PLAZA_MEMORY_ID_PREFIX)
          ? <span className="text-xs px-1.5 rounded bg-amber-500/15 font-medium text-amber-800 dark:text-amber-200" title={t('plaza.memoryBadgeTitle')}>{t('plaza.memoryBadge')}</span>
          : <span className="text-xs px-1.5 rounded bg-violet-600/15 font-medium text-violet-700 dark:text-violet-300" title={t('memory.userDefinedPlaceholder')}>{t('memory.userDefinedBadge')}</span>)}
        {m.memory_type && <span className="text-xs px-1.5 rounded bg-violet-500/10 text-violet-600 dark:text-violet-400">{t(`memory.type.${m.memory_type}`, { defaultValue: m.memory_type })}</span>}
        {m.durability && <span className={`text-xs px-1.5 rounded ${m.durability === 'long_term' ? 'bg-emerald-500/10 text-emerald-700 dark:text-emerald-300' : m.durability === 'short_term' ? 'bg-sky-500/10 text-sky-700 dark:text-sky-300' : 'bg-gray-200 text-gray-600 dark:bg-gray-600 dark:text-gray-200'}`}>{t(`memory.durability${m.durability === 'long_term' ? 'LongTerm' : m.durability === 'short_term' ? 'ShortTerm' : 'Session'}`)}</span>}
        {(m.domains ?? []).map((domain) => <span key={domain.id} className="text-xs px-1.5 rounded bg-indigo-500/10 text-indigo-700 dark:text-indigo-300" title={domain.description || domain.name}>{domain.name}</span>)}
        {level && ranking && <span className={`text-xs px-1.5 rounded ${level === 'high' ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300' : level === 'medium' ? 'bg-sky-500/10 text-sky-700 dark:text-sky-300' : 'bg-gray-200 text-gray-600 dark:bg-gray-600 dark:text-gray-200'}`}>{t(`memory.importance${level[0].toUpperCase()}${level.slice(1)}`, { score: ranking.score })}</span>}
        {ranking && <span className="text-xs text-gray-500">{t('memory.importanceEvidence', { sessions: ranking.supporting_sessions, agents: ranking.supporting_agents, recalls: ranking.recall_count })}</span>}
        {(m.event_time || m.last_update_at) && <span className="text-xs text-gray-500" title={m.event_time ? t('memory.eventTimeTitle') : t('memory.memoryOrganizeTime')}>{formatLocalDateTime(m.event_time || m.last_update_at || '')}</span>}
      </div>
    </div>
  )
})
