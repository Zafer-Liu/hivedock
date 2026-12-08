import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Loader2, Pencil, Trash2 } from 'lucide-react'
import { useMemoryFields } from '../store/memoryStore'
import type { MemoryItem } from '../types/memory'
import { PLAZA_MEMORY_ID_PREFIX } from '../types/plaza'
import { useConfirmDialog } from './ConfirmDialog'

/**
 * L2 工作记忆与 L3 长期 Profile 卡片各自显示归属本层的 user_defined 条目
 * （id 前缀 local-user-l2: / local-user-l3:，旧版 local-user: 归入 l3），
 * 支持内联编辑与删除。广场获取的记忆（plaza:）不属于任何注入层，不在此列出。
 */
export function UserMemoryList({ accent, scope, memories }: { accent: 'sky' | 'violet'; scope: 'l2' | 'l3'; memories: MemoryItem[] }) {
  const { t } = useTranslation()
  const { updateMemory, deleteMemory } = useMemoryFields('updateMemory', 'deleteMemory')
  const customMemories = useMemo(() => memories.filter((memory) => {
    if (!memory.user_defined || memory.id.startsWith(PLAZA_MEMORY_ID_PREFIX)) return false
    return scope === 'l2'
      ? memory.id.startsWith('local-user-l2:')
      : !memory.id.startsWith('local-user-l2:')
  }), [memories, scope])
  const [editingId, setEditingId] = useState<string | null>(null)
  const [editContent, setEditContent] = useState('')
  const [savingId, setSavingId] = useState<string | null>(null)
  const [deletingId, setDeletingId] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const { confirm, confirmDialog } = useConfirmDialog()

  // 列表在确认期间被清空时仍要渲染挂起的确认弹窗，否则 Promise 会一直悬空。
  if (!customMemories.length) return confirmDialog

  const accentText = accent === 'sky' ? 'text-sky-700 dark:text-sky-300' : 'text-violet-700 dark:text-violet-300'
  const accentSave = accent === 'sky'
    ? 'border-sky-300 text-sky-700 hover:bg-sky-100 dark:border-sky-700 dark:text-sky-200 dark:hover:bg-sky-950/40'
    : 'border-violet-300 text-violet-700 hover:bg-violet-100 dark:border-violet-700 dark:text-violet-200 dark:hover:bg-violet-950/40'

  const handleSave = async (id: string) => {
    const content = editContent.trim()
    if (!content) return
    setSavingId(id)
    setError(null)
    try {
      await updateMemory(id, content)
      setEditingId(null)
      setEditContent('')
    } catch (err) {
      setError(String(err))
    } finally {
      setSavingId(null)
    }
  }

  const handleDelete = async (id: string) => {
    const target = customMemories.find((memory) => memory.id === id)
    if (!(await confirm({
      title: t('memory.customMemoryDeleteTitle'),
      message: t('memory.customMemoryDeleteConfirm'),
      detailLines: target ? [{ label: t('memory.customMemoryContent'), value: target.memory }] : undefined,
      confirmLabel: t('memory.customMemoryDelete'),
      tone: 'danger',
    }))) return
    setDeletingId(id)
    setError(null)
    try {
      await deleteMemory(id)
    } catch (err) {
      setError(String(err))
    } finally {
      setDeletingId(null)
    }
  }

  return (
    <div className="space-y-1.5">
      {confirmDialog}
      <p className={`text-xs font-medium ${accentText}`}>{t('memory.customMemoryList', { count: customMemories.length })}</p>
      {error && <p className="rounded border border-red-200 bg-red-50 px-2 py-1 text-xs text-red-700 dark:border-red-900/70 dark:bg-red-950/30 dark:text-red-300">{error}</p>}
      {customMemories.map((memory) => (
        <div key={memory.id} className="rounded-md border border-gray-200 bg-white/70 px-2.5 py-2 dark:border-gray-700 dark:bg-gray-900/30">
          {editingId === memory.id ? (
            <div className="space-y-1.5">
              <textarea
                value={editContent}
                onChange={(event) => setEditContent(event.target.value)}
                rows={3}
                className="w-full rounded-md border border-gray-300 bg-white px-2.5 py-1.5 text-sm text-gray-800 focus:outline-none focus:ring-1 focus:ring-violet-500 dark:border-gray-600 dark:bg-gray-700 dark:text-gray-100"
              />
              <div className="flex items-center gap-2">
                <button type="button" onClick={() => { void handleSave(memory.id) }} disabled={savingId === memory.id || !editContent.trim()} className={`inline-flex items-center gap-1 rounded border px-2 py-0.5 text-xs font-medium disabled:opacity-50 ${accentSave}`}>
                  {savingId === memory.id ? <Loader2 size={12} className="animate-spin" /> : null}
                  {savingId === memory.id ? t('memory.customMemorySaving') : t('memory.l3Save')}
                </button>
                <button type="button" onClick={() => { setEditingId(null); setEditContent('') }} disabled={savingId === memory.id} className="rounded border border-gray-300 px-2 py-0.5 text-xs font-medium text-gray-700 hover:bg-gray-100 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-700">{t('memory.l3Cancel')}</button>
              </div>
            </div>
          ) : (
            <div className="flex items-start gap-2">
              <span className="mt-0.5 shrink-0 rounded bg-gray-100 px-1.5 py-0.5 font-mono text-[11px] text-gray-600 dark:bg-gray-700 dark:text-gray-300">{memory.memory_type ?? 'fact'}</span>
              <p className="min-w-0 flex-1 whitespace-pre-wrap break-words text-sm text-gray-800 dark:text-gray-100">{memory.memory}</p>
              <div className="flex shrink-0 items-center gap-1">
                <button type="button" onClick={() => { setEditingId(memory.id); setEditContent(memory.memory) }} disabled={deletingId === memory.id} className="inline-flex items-center gap-1 rounded border border-gray-300 px-1.5 py-0.5 text-xs font-medium text-gray-700 hover:bg-gray-100 disabled:opacity-50 dark:border-gray-600 dark:text-gray-200 dark:hover:bg-gray-700"><Pencil size={11} />{t('memory.l2Edit')}</button>
                <button type="button" onClick={() => { void handleDelete(memory.id) }} disabled={deletingId === memory.id} className="inline-flex items-center gap-1 rounded border border-red-200 px-1.5 py-0.5 text-xs font-medium text-red-700 hover:bg-red-50 disabled:opacity-50 dark:border-red-900/70 dark:text-red-300 dark:hover:bg-red-950/30">{deletingId === memory.id ? <Loader2 size={11} className="animate-spin" /> : <Trash2 size={11} />}{t('memory.customMemoryDelete')}</button>
              </div>
            </div>
          )}
        </div>
      ))}
    </div>
  )
}
