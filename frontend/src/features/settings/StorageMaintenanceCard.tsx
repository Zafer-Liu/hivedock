import { memo, useCallback, useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { useTranslation } from 'react-i18next'
import { AlertCircle, Archive, CheckCircle2, Clock, HardDrive, Loader2, RefreshCw, RotateCcw, ShieldCheck, Trash2 } from 'lucide-react'
import { ErrorRecovery } from '../../components/ErrorRecovery'

interface ArchiveExclusionSummary {
  too_recent: number
  active_session: number
  pending_extraction: number
  missing_usage: number
  non_post_tool_use: number
  already_archived: number
}

interface StorageMetrics {
  main_db_bytes: number
  wal_bytes: number
  page_size: number
  page_count: number
  freelist_count: number
  reclaimable_bytes: number
  archive_shard_count: number
  archive_disk_bytes: number
  archive_raw_bytes: number
  archived_event_rows: number
  archived_mcp_log_rows: number
  disk_available_bytes: number | null
  compact_disk_budget_ok: boolean
}

interface HistoryArchivePreview {
  retention_days: number
  cutoff_utc: string
  eligible_event_rows: number
  eligible_event_bytes: number
  eligible_mcp_log_rows: number
  eligible_mcp_log_bytes: number
  event_exclusions: ArchiveExclusionSummary
  mcp_log_too_recent: number
  mcp_log_already_archived: number
  storage: StorageMetrics
}

interface HistoryArchiveRunReport {
  batch_id: string
  archived_events: number
  archived_mcp_logs: number
  skipped_concurrent: number
  shards_written: number
  raw_bytes_archived: number
  compressed_bytes_written: number
  has_more: boolean
  elapsed_ms: number
  storage: StorageMetrics
}

interface HistoryArchiveRestoreReport {
  restored_events: number
  restored_mcp_logs: number
  restored_bytes: number
  has_more: boolean
  elapsed_ms: number
  storage: StorageMetrics
}

interface HistoryArchiveVerifyReport {
  verified_shards: number
  verified_refs: number
  issues: string[]
}

interface HistoryArchiveOrphanReport {
  removed_shard_rows: number
  removed_files: number
  reclaimed_bytes: number
}

interface DatabaseCompactReport {
  before_main_bytes: number
  after_main_bytes: number
  before_wal_bytes: number
  after_wal_bytes: number
  before_freelist_count: number
  after_freelist_count: number
  reclaimed_bytes: number
  elapsed_ms: number
}

interface HistoryArchiveScheduleSettings {
  enabled: boolean
  retention_days: number
  interval_hours: number
  batch_rows: number
  last_run_at: string | null
  last_archived_events: number
  last_archived_mcp_logs: number
  last_raw_bytes: number
  last_error: string | null
}

const INTERVAL_OPTIONS = [6, 12, 24, 72, 168] as const

function formatBytes(bytes: number): string {
  const abs = Math.abs(bytes)
  const sign = bytes < 0 ? '-' : ''
  if (abs >= 1024 * 1024 * 1024) return `${sign}${(abs / (1024 * 1024 * 1024)).toFixed(2)} GiB`
  if (abs >= 1024 * 1024) return `${sign}${(abs / (1024 * 1024)).toFixed(1)} MiB`
  if (abs >= 1024) return `${sign}${(abs / 1024).toFixed(1)} KiB`
  return `${sign}${abs} B`
}

type ActionStatus =
  | { kind: 'idle' }
  | { kind: 'working'; label: string }
  | { kind: 'success'; label: string }
  | { kind: 'error'; label: string }

export const StorageMaintenanceCard = memo(function StorageMaintenanceCard() {
  const { t } = useTranslation()
  const [retentionDays, setRetentionDays] = useState(30)
  const [schedule, setSchedule] = useState<HistoryArchiveScheduleSettings | null>(null)
  const [savingSchedule, setSavingSchedule] = useState(false)
  const [preview, setPreview] = useState<HistoryArchivePreview | null>(null)
  const [status, setStatus] = useState<ActionStatus>({ kind: 'idle' })

  const busy = status.kind === 'working'

  useEffect(() => {
    let active = true
    invoke<HistoryArchiveScheduleSettings>('telemetry_history_archive_schedule_get')
      .then((loaded) => {
        if (!active) return
        setSchedule(loaded)
        setRetentionDays(loaded.retention_days)
      })
      .catch(() => {})
    return () => { active = false }
  }, [])

  const saveSchedule = useCallback(async (next: {
    enabled: boolean
    retentionDays?: number
    intervalHours?: number
  }) => {
    setSavingSchedule(true)
    try {
      const updated = await invoke<HistoryArchiveScheduleSettings>('telemetry_history_archive_schedule_set', {
        enabled: next.enabled,
        retentionDays: next.retentionDays ?? retentionDays,
        intervalHours: next.intervalHours ?? schedule?.interval_hours ?? 24,
      })
      setSchedule(updated)
      setStatus({ kind: 'success', label: t('storageArchive.autoSaved') })
    } catch (error) {
      setStatus({ kind: 'error', label: String(error) })
    } finally {
      setSavingSchedule(false)
    }
  }, [retentionDays, schedule?.interval_hours, t])

  const loadPreview = useCallback(async (days = retentionDays) => {
    setStatus({ kind: 'working', label: t('storageArchive.loadingPreview') })
    try {
      const data = await invoke<HistoryArchivePreview>('telemetry_history_archive_preview', {
        retentionDays: days,
      })
      setPreview(data)
      setStatus({ kind: 'idle' })
    } catch (error) {
      setStatus({ kind: 'error', label: String(error) })
    }
  }, [retentionDays, t])

  const handleRunArchive = useCallback(async () => {
    setStatus({ kind: 'working', label: t('storageArchive.archiving') })
    try {
      const report = await invoke<HistoryArchiveRunReport>('telemetry_history_archive_run', {
        retentionDays,
        maxRows: 2000,
      })
      const refreshed = await invoke<HistoryArchivePreview>('telemetry_history_archive_preview', {
        retentionDays,
      })
      setPreview(refreshed)
      setStatus({
        kind: 'success',
        label: t('storageArchive.archiveDone', {
          events: report.archived_events,
          logs: report.archived_mcp_logs,
          raw: formatBytes(report.raw_bytes_archived),
          compressed: formatBytes(report.compressed_bytes_written),
          more: report.has_more ? t('storageArchive.moreRemaining') : '',
        }),
      })
    } catch (error) {
      setStatus({ kind: 'error', label: String(error) })
    }
  }, [retentionDays, t])

  const handleVerify = useCallback(async () => {
    setStatus({ kind: 'working', label: t('storageArchive.verifying') })
    try {
      const report = await invoke<HistoryArchiveVerifyReport>('telemetry_history_archive_verify')
      if (report.issues.length > 0) {
        setStatus({
          kind: 'error',
          label: t('storageArchive.verifyFailed', { count: report.issues.length, detail: report.issues[0] }),
        })
      } else {
        setStatus({
          kind: 'success',
          label: t('storageArchive.verifyOk', { shards: report.verified_shards, refs: report.verified_refs }),
        })
      }
    } catch (error) {
      setStatus({ kind: 'error', label: String(error) })
    }
  }, [t])

  const handleRestore = useCallback(async () => {
    setStatus({ kind: 'working', label: t('storageArchive.restoring') })
    try {
      const report = await invoke<HistoryArchiveRestoreReport>('telemetry_history_archive_restore', {
        maxRows: 2000,
      })
      const refreshed = await invoke<HistoryArchivePreview>('telemetry_history_archive_preview', {
        retentionDays,
      })
      setPreview(refreshed)
      setStatus({
        kind: 'success',
        label: t('storageArchive.restoreDone', {
          events: report.restored_events,
          logs: report.restored_mcp_logs,
          more: report.has_more ? t('storageArchive.moreRemaining') : '',
        }),
      })
    } catch (error) {
      setStatus({ kind: 'error', label: String(error) })
    }
  }, [retentionDays, t])

  const handleReconcileOrphans = useCallback(async () => {
    setStatus({ kind: 'working', label: t('storageArchive.reconciling') })
    try {
      const report = await invoke<HistoryArchiveOrphanReport>('telemetry_history_archive_reconcile_orphans')
      setStatus({
        kind: 'success',
        label: t('storageArchive.reconcileDone', {
          files: report.removed_files,
          reclaimed: formatBytes(report.reclaimed_bytes),
        }),
      })
    } catch (error) {
      setStatus({ kind: 'error', label: String(error) })
    }
  }, [t])

  const handleCompact = useCallback(async () => {
    setStatus({ kind: 'working', label: t('storageArchive.compacting') })
    try {
      const report = await invoke<DatabaseCompactReport>('telemetry_database_compact')
      const refreshed = await invoke<HistoryArchivePreview>('telemetry_history_archive_preview', {
        retentionDays,
      })
      setPreview(refreshed)
      setStatus({
        kind: 'success',
        label: t('storageArchive.compactDone', {
          before: formatBytes(report.before_main_bytes),
          after: formatBytes(report.after_main_bytes),
          reclaimed: formatBytes(Math.max(0, report.reclaimed_bytes)),
        }),
      })
    } catch (error) {
      setStatus({ kind: 'error', label: String(error) })
    }
  }, [retentionDays, t])

  const eligibleTotalRows = (preview?.eligible_event_rows ?? 0) + (preview?.eligible_mcp_log_rows ?? 0)
  const archivedTotalRows = (preview?.storage.archived_event_rows ?? 0) + (preview?.storage.archived_mcp_log_rows ?? 0)

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        <label className="inline-flex items-center gap-1.5 text-xs text-gray-600 dark:text-gray-300">
          <span>{t('storageArchive.retentionLabel')}</span>
          <input
            type="number"
            min={1}
            max={3650}
            value={retentionDays}
            disabled={busy}
            onChange={(event) => {
              const value = Number.parseInt(event.target.value, 10)
              if (Number.isFinite(value)) setRetentionDays(Math.max(1, Math.min(3650, value)))
            }}
            onBlur={() => {
              if (schedule?.enabled && retentionDays !== schedule.retention_days) {
                void saveSchedule({ enabled: true, retentionDays })
              }
            }}
            className="w-20 rounded-md border border-gray-300 bg-white px-2 py-1 text-xs text-gray-800 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100"
          />
          <span>{t('storageArchive.daysUnit')}</span>
        </label>
        <button
          type="button"
          onClick={() => { void loadPreview() }}
          disabled={busy}
          className="inline-flex items-center gap-1.5 rounded-lg border border-gray-200 px-3 py-1.5 text-xs font-medium text-gray-700 hover:bg-gray-50 disabled:opacity-40 dark:border-gray-700 dark:text-gray-200 dark:hover:bg-gray-800"
        >
          {busy ? <Loader2 size={13} className="animate-spin" /> : <RefreshCw size={13} />}
          {t('storageArchive.previewAction')}
        </button>
      </div>

      <div className="rounded-lg border border-gray-200 bg-gray-50/50 p-2.5 text-xs dark:border-gray-700/80 dark:bg-gray-900/30">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <label className="inline-flex cursor-pointer items-center gap-2 font-medium text-gray-700 dark:text-gray-200">
            <input
              type="checkbox"
              checked={schedule?.enabled ?? false}
              disabled={busy || savingSchedule}
              onChange={(event) => {
                void saveSchedule({ enabled: event.target.checked })
              }}
              className="h-3.5 w-3.5 rounded border-gray-300 text-violet-600 focus:ring-violet-500"
            />
            <Clock size={13} className="text-gray-500 dark:text-gray-400" />
            <span>{t('storageArchive.autoScheduleLabel')}</span>
          </label>
          <label className="inline-flex items-center gap-1.5 text-gray-600 dark:text-gray-300">
            <span>{t('storageArchive.autoIntervalLabel')}</span>
            <select
              value={schedule?.interval_hours ?? 24}
              disabled={busy || savingSchedule}
              onChange={(event) => {
                const hours = Number.parseInt(event.target.value, 10)
                if (Number.isFinite(hours)) {
                  void saveSchedule({ enabled: schedule?.enabled ?? false, intervalHours: hours })
                }
              }}
              className="rounded-md border border-gray-300 bg-white px-2 py-1 text-xs text-gray-800 dark:border-gray-600 dark:bg-gray-800 dark:text-gray-100"
            >
              {INTERVAL_OPTIONS.map((hours) => (
                <option key={hours} value={hours}>
                  {t('storageArchive.autoIntervalHours', { hours })}
                </option>
              ))}
            </select>
          </label>
        </div>
        <p className="mt-1 text-[11px] leading-4 text-gray-500 dark:text-gray-400">
          {t('storageArchive.autoScheduleHint')}
        </p>
        {schedule?.last_run_at && (
          <p className="mt-1 text-[11px] text-gray-500 dark:text-gray-400">
            {t('storageArchive.autoLastRun', {
              time: new Date(schedule.last_run_at).toLocaleString(),
              events: schedule.last_archived_events,
              logs: schedule.last_archived_mcp_logs,
            })}
          </p>
        )}
        {schedule?.last_error && (
          <p className="mt-1 text-[11px] text-red-600 dark:text-red-400">
            {t('storageArchive.autoLastError', { error: schedule.last_error })}
          </p>
        )}
      </div>

      {preview && (
        <div className="space-y-2.5 rounded-lg border border-gray-200 bg-gray-50/70 p-3 text-xs dark:border-gray-700 dark:bg-gray-900/40">
          <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
            <div>
              <p className="text-gray-500 dark:text-gray-400">{t('storageArchive.mainDbSize')}</p>
              <p className="font-semibold text-gray-900 dark:text-gray-100">{formatBytes(preview.storage.main_db_bytes)}</p>
              {preview.storage.wal_bytes > 0 && (
                <p className="text-[11px] text-gray-500">WAL {formatBytes(preview.storage.wal_bytes)}</p>
              )}
            </div>
            <div>
              <p className="text-gray-500 dark:text-gray-400">{t('storageArchive.reclaimableSize')}</p>
              <p className="font-semibold text-gray-900 dark:text-gray-100">{formatBytes(preview.storage.reclaimable_bytes)}</p>
              <p className="text-[11px] text-gray-500">{preview.storage.freelist_count.toLocaleString()} pages</p>
            </div>
            <div>
              <p className="text-gray-500 dark:text-gray-400">{t('storageArchive.archivedSize')}</p>
              <p className="font-semibold text-gray-900 dark:text-gray-100">{formatBytes(preview.storage.archive_disk_bytes)}</p>
              <p className="text-[11px] text-gray-500">
                {t('storageArchive.archivedRawHint', {
                  raw: formatBytes(preview.storage.archive_raw_bytes),
                  shards: preview.storage.archive_shard_count,
                })}
              </p>
            </div>
            <div>
              <p className="text-gray-500 dark:text-gray-400">{t('storageArchive.eligibleCandidate')}</p>
              <p className="font-semibold text-violet-700 dark:text-violet-300">
                {formatBytes(preview.eligible_event_bytes + preview.eligible_mcp_log_bytes)}
              </p>
              <p className="text-[11px] text-gray-500">
                {t('storageArchive.eligibleBreakdown', {
                  events: preview.eligible_event_rows,
                  logs: preview.eligible_mcp_log_rows,
                })}
              </p>
            </div>
          </div>

          <p className="text-[11px] leading-5 text-gray-500 dark:text-gray-400">
            {t('storageArchive.exclusionsLine', {
              recent: preview.event_exclusions.too_recent + preview.mcp_log_too_recent,
              active: preview.event_exclusions.active_session,
              pending: preview.event_exclusions.pending_extraction,
              missingUsage: preview.event_exclusions.missing_usage,
              retainedTypes: preview.event_exclusions.non_post_tool_use,
            })}
          </p>

          <div className="flex flex-wrap gap-2 pt-1">
            <button
              type="button"
              onClick={() => { void handleRunArchive() }}
              disabled={busy || eligibleTotalRows === 0}
              className="inline-flex items-center gap-1.5 rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-violet-500 disabled:opacity-40"
            >
              <Archive size={13} />
              {t('storageArchive.runArchive')}
            </button>
            <button
              type="button"
              onClick={() => { void handleCompact() }}
              disabled={busy || !preview.storage.compact_disk_budget_ok}
              title={!preview.storage.compact_disk_budget_ok ? t('storageArchive.compactDiskLow') : undefined}
              className="inline-flex items-center gap-1.5 rounded-lg border border-violet-300 px-3 py-1.5 text-xs font-medium text-violet-700 hover:bg-violet-50 disabled:opacity-40 dark:border-violet-600 dark:text-violet-300 dark:hover:bg-violet-950/40"
            >
              <HardDrive size={13} />
              {t('storageArchive.compactDb')}
            </button>
            <button
              type="button"
              onClick={() => { void handleVerify() }}
              disabled={busy || archivedTotalRows === 0}
              className="inline-flex items-center gap-1.5 rounded-lg border border-gray-200 px-2.5 py-1.5 text-xs font-medium text-gray-700 hover:bg-gray-50 disabled:opacity-40 dark:border-gray-700 dark:text-gray-200 dark:hover:bg-gray-800"
            >
              <ShieldCheck size={13} />
              {t('storageArchive.verifyAction')}
            </button>
            <button
              type="button"
              onClick={() => { void handleRestore() }}
              disabled={busy || archivedTotalRows === 0}
              className="inline-flex items-center gap-1.5 rounded-lg border border-gray-200 px-2.5 py-1.5 text-xs font-medium text-gray-700 hover:bg-gray-50 disabled:opacity-40 dark:border-gray-700 dark:text-gray-200 dark:hover:bg-gray-800"
            >
              <RotateCcw size={13} />
              {t('storageArchive.restoreAction')}
            </button>
            <button
              type="button"
              onClick={() => { void handleReconcileOrphans() }}
              disabled={busy}
              className="inline-flex items-center gap-1.5 rounded-lg border border-gray-200 px-2.5 py-1.5 text-xs font-medium text-gray-600 hover:bg-gray-50 disabled:opacity-40 dark:border-gray-700 dark:text-gray-300 dark:hover:bg-gray-800"
            >
              <Trash2 size={13} />
              {t('storageArchive.reconcileOrphans')}
            </button>
          </div>
        </div>
      )}

      {status.kind === 'success' && (
        <div className="flex items-start gap-2 text-xs text-green-600 dark:text-green-400">
          <CheckCircle2 size={14} className="mt-0.5 shrink-0" />
          <span>{status.label}</span>
        </div>
      )}
      {status.kind === 'error' && (
        <div role="alert" className="flex items-start gap-2 text-xs text-red-600 dark:text-red-400">
          <AlertCircle size={14} className="mt-0.5 shrink-0" />
          <div className="min-w-0 flex-1">
            <p className="break-all">{status.label}</p>
            <ErrorRecovery error={status.label} />
          </div>
        </div>
      )}
      {status.kind === 'working' && (
        <div className="flex items-center gap-2 text-xs text-gray-500">
          <Loader2 size={14} className="animate-spin" />
          <span>{status.label}</span>
        </div>
      )}

      <p className="text-xs leading-5 text-gray-500 dark:text-gray-400">{t('storageArchive.safetyHint')}</p>
    </div>
  )
})
