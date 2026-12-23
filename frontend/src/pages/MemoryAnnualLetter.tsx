import { memo, useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { invoke } from '@tauri-apps/api/core'
import { Brain, Loader2, Mail, Plug, RefreshCw, Settings2, Sparkles, X } from 'lucide-react'
import logoUrl from '../assets/logo.png'
import { ErrorRecovery } from '../components/ErrorRecovery'
import { LetterPaperView } from '../features/annual-letter/LetterPaperView'
import { resolveAnnualLetterReadiness } from '../lib/annualLetterFormat'
import { useAnnualLetterStore } from '../store/annualLetterStore'

export const MemoryAnnualLetter = memo(function MemoryAnnualLetter({
  onOpenLlmSettings,
  onOpenCapture,
  onOpenPendingMemories,
  active,
}: {
  onBack?: () => void
  onOpenLlmSettings: () => void
  onOpenCapture?: () => void
  onOpenPendingMemories?: () => void
  active: boolean
}) {
  const { t, i18n } = useTranslation()
  const selectedYear = useAnnualLetterStore((s) => s.selectedYear)
  const overview = useAnnualLetterStore((s) => s.overview)
  const selectedLetterId = useAnnualLetterStore((s) => s.selectedLetterId)
  const providers = useAnnualLetterStore((s) => s.providers)
  const selectedProviderId = useAnnualLetterStore((s) => s.selectedProviderId)
  const generating = useAnnualLetterStore((s) => s.generating)
  const progress = useAnnualLetterStore((s) => s.progress)
  const startedAtMs = useAnnualLetterStore((s) => s.startedAtMs)
  const deliveryError = useAnnualLetterStore((s) => s.deliveryError)
  const loadError = useAnnualLetterStore((s) => s.loadError)

  const loadOverview = useAnnualLetterStore((s) => s.loadOverview)
  const loadProviders = useAnnualLetterStore((s) => s.loadProviders)
  const setSelectedYear = useAnnualLetterStore((s) => s.setSelectedYear)
  const setSelectedLetterId = useAnnualLetterStore((s) => s.setSelectedLetterId)
  const setSelectedProviderId = useAnnualLetterStore((s) => s.setSelectedProviderId)
  const startGeneration = useAnnualLetterStore((s) => s.startGeneration)
  const cancelGeneration = useAnnualLetterStore((s) => s.cancelGeneration)
  const dismissDeliveryToast = useAnnualLetterStore((s) => s.dismissDeliveryToast)
  const clearLoadError = useAnnualLetterStore((s) => s.clearLoadError)

  const [refreshing, setRefreshing] = useState(false)
  const [scanningLedger, setScanningLedger] = useState(false)
  const [composeOpen, setComposeOpen] = useState(false)
  const [elapsedSeconds, setElapsedSeconds] = useState(0)
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)
  const composeRef = useRef<HTMLDivElement | null>(null)

  const flash = useCallback((kind: 'ok' | 'err', text: string) => {
    const next = { kind, text }
    setNotice(next)
    if (kind === 'ok') {
      window.setTimeout(() => setNotice((cur) => (cur === next ? null : cur)), 3200)
    }
  }, [])

  useEffect(() => {
    if (!active) return
    void loadProviders()
    void loadOverview(useAnnualLetterStore.getState().selectedYear)
  }, [active, loadProviders, loadOverview])

  useEffect(() => {
    if (!composeOpen) return
    const onPointerDown = (event: MouseEvent) => {
      if (composeRef.current && !composeRef.current.contains(event.target as Node)) {
        setComposeOpen(false)
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setComposeOpen(false)
    }
    document.addEventListener('mousedown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('mousedown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [composeOpen])

  useEffect(() => {
    if (!generating || !startedAtMs) {
      setElapsedSeconds(0)
      return
    }
    const tick = () => setElapsedSeconds(Math.max(0, Math.floor((Date.now() - startedAtMs) / 1000)))
    tick()
    const id = window.setInterval(tick, 1000)
    return () => window.clearInterval(id)
  }, [generating, startedAtMs])

  const letters = overview?.letters ?? []
  const activeLetter = letters.find((item) => item.id === selectedLetterId) ?? letters[0] ?? null
  const hasMemories = overview
    ? overview.year_l1_count > 0 || overview.custom_count > 0 || overview.l2_snapshot_count > 0 || overview.has_l3_profile
    : false
  const hasProvider = providers.length > 0
  const yearOptions = overview?.available_years ?? []
  const activeDays = overview?.active_days_count ?? 0
  const connectedAgentCount = overview?.connected_agent_count ?? 0
  const ledgerSessionCount = Math.max(overview?.pending_session_count ?? 0, overview?.session_count ?? 0)
  const readiness = resolveAnnualLetterReadiness({
    hasMemories,
    hasProvider,
    connectedAgentCount,
    sessionCount: overview?.session_count ?? 0,
    pendingSessionCount: overview?.pending_session_count ?? 0,
  })

  const handleScanLedger = async () => {
    if (scanningLedger) return
    setScanningLedger(true)
    try {
      const result = await invoke<{ conversations_imported: number; usage_updated: number }>('telemetry_scan_local_ledger')
      await loadOverview(selectedYear)
      if (result.conversations_imported > 0 || result.usage_updated > 0) {
        flash('ok', t('memory.letter.scanLedgerDone', {
          conversations: result.conversations_imported,
          usage: result.usage_updated,
        }))
      } else {
        flash('ok', t('memory.letter.scanLedgerEmpty'))
      }
    } catch (error) {
      flash('err', t('memory.letter.scanLedgerFailed', { error: String(error) }))
    } finally {
      setScanningLedger(false)
    }
  }

  const handleRefresh = async () => {
    if (refreshing) return
    setRefreshing(true)
    await Promise.all([loadProviders(), loadOverview(selectedYear)])
    setRefreshing(false)
  }

  const handleStartWrite = async () => {
    if (generating || !hasMemories || !hasProvider) return
    setComposeOpen(false)
    const lang = i18n.language.toLowerCase().startsWith('zh') ? 'zh' : 'en'
    const started = await startGeneration(selectedYear, lang, selectedProviderId || undefined)
    if (!started) {
      flash('err', useAnnualLetterStore.getState().deliveryError ?? t('memory.letter.generateFailed', { error: '' }))
    }
  }

  const progressText = (() => {
    if (!progress) return t('memory.letter.progressCollecting', { year: selectedYear })
    if (progress.phase === 'monthly') {
      return t('memory.letter.progressMonthly', {
        label: progress.period_label ?? t('memory.letter.monthLabel', { month: progress.month ?? 1 }),
        step: progress.current_step,
        total: Math.max(1, progress.total_steps),
      })
    }
    if (progress.phase === 'recalling') return progress.period_label || t('memory.letter.progressRecalling')
    if (progress.phase === 'planning') return t('memory.letter.progressPlanning')
    if (progress.phase === 'writing') return t('memory.letter.progressWriting')
    if (progress.phase === 'polishing') return t('memory.letter.progressPolishing')
    if (progress.phase === 'saving') return t('memory.letter.progressSaving')
    return t('memory.letter.progressCollecting', { year: progress.year })
  })()

  const progressPercent = (() => {
    if (!progress || progress.total_steps <= 0) return 10
    if (progress.phase === 'collecting') return 10
    if (progress.phase === 'recalling') return 42
    if (progress.phase === 'planning') return 66
    if (progress.phase === 'writing') return 82
    if (progress.phase === 'polishing') return 93
    if (progress.phase === 'saving') return 98
    return 42
  })()

  return (
    <div className="h-full min-h-0 flex-1 overflow-y-auto bg-[var(--app-canvas)] text-[var(--app-text)]">
      <div className="mx-auto w-full max-w-[820px] space-y-6 px-6 py-7 sm:px-10 sm:py-9">
        {/* Single calm control strip (global app-contextbar already renders breadcrumb) */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-2.5">
            {yearOptions.length > 0 && (
              <select
                value={selectedYear}
                disabled={generating}
                onChange={(e) => setSelectedYear(Number(e.target.value))}
                aria-label={t('memory.letter.yearLabel')}
                className="rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] outline-none hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                {yearOptions.map((opt) => (
                  <option key={opt.year} value={opt.year}>
                    {opt.active_days_count > 0
                      ? t('memory.letter.yearLabelWithDays', { year: opt.year, days: opt.active_days_count })
                      : t('memory.letter.yearLabelPlain', { year: opt.year })}
                  </option>
                ))}
              </select>
            )}

            {overview && activeDays > 0 && (
              <span className="text-xs tabular-nums text-[var(--app-secondary)]">
                {t('memory.letter.journeyDays', { days: activeDays })}
              </span>
            )}

            {letters.length > 1 && (
              <div className="flex flex-wrap items-center gap-1.5 pl-1">
                {letters.map((item, idx) => {
                  const selected = activeLetter?.id === item.id
                  return (
                    <button
                      key={item.id}
                      type="button"
                      onClick={() => setSelectedLetterId(item.id)}
                      className={`rounded-full border px-2.5 py-0.5 text-[11px] tabular-nums transition-colors ${
                        selected
                          ? 'border-[var(--letter-seal)] bg-[var(--letter-seal-soft)] font-semibold text-[var(--app-text)]'
                          : 'border-[var(--app-control-stroke)] text-[var(--app-secondary)] hover:bg-[var(--app-hover)]'
                      }`}
                    >
                      {idx === 0
                        ? t('memory.letter.editionLatest', { date: item.created_at.slice(5, 10) })
                        : item.created_at.slice(5, 10)}
                    </button>
                  )
                })}
              </div>
            )}
          </div>

          <div className="flex items-center gap-2">
            {activeLetter && !generating && (
              <div ref={composeRef} className="relative">
                <button
                  type="button"
                  aria-expanded={composeOpen}
                  onClick={() => setComposeOpen((open) => !open)}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                >
                  <Sparkles size={13} />
                  {t('memory.letter.writeAnother')}
                </button>

                {composeOpen && (
                  <div className="absolute right-0 z-20 mt-1.5 w-64 space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 shadow-lg">
                    {providers.length > 1 && (
                      <label className="block space-y-1 text-xs">
                        <span className="font-medium text-[var(--app-secondary)]">
                          {t('memory.letter.modelLabel')}
                        </span>
                        <select
                          value={selectedProviderId}
                          onChange={(e) => setSelectedProviderId(e.target.value)}
                          className="w-full rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-bg)] px-2 py-1.5 text-xs text-[var(--app-text)]"
                        >
                          {providers.map((p) => (
                            <option key={p.id} value={p.id}>
                              {p.name} · {p.model}
                            </option>
                          ))}
                        </select>
                      </label>
                    )}

                    {hasProvider ? (
                      <button
                        type="button"
                        disabled={!hasMemories}
                        onClick={() => void handleStartWrite()}
                        className="inline-flex w-full items-center justify-center gap-1.5 rounded-lg px-3 py-2 text-xs font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-50"
                        style={{ backgroundColor: 'var(--letter-seal)' }}
                      >
                        <Mail size={13} />
                        {t('memory.letter.generateAction', { year: selectedYear })}
                      </button>
                    ) : (
                      <button
                        type="button"
                        onClick={() => {
                          setComposeOpen(false)
                          onOpenLlmSettings()
                        }}
                        className="inline-flex w-full items-center justify-center gap-1.5 rounded-lg border border-[var(--app-control-stroke)] px-3 py-2 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                      >
                        <Settings2 size={13} />
                        {t('memory.letter.openModelSettings')}
                      </button>
                    )}
                  </div>
                )}
              </div>
            )}

            <button
              type="button"
              disabled={refreshing}
              onClick={() => void handleRefresh()}
              aria-label={t('common.refresh')}
              className="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] disabled:opacity-50"
            >
              <RefreshCw size={13} className={refreshing ? 'animate-spin' : ''} />
            </button>
          </div>
        </div>

        {/* Notices */}
        {notice && (
          <div
            role="status"
            className={`rounded-lg border px-3.5 py-2 text-xs ${
              notice.kind === 'ok'
                ? 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/60 dark:bg-emerald-950/30 dark:text-emerald-200'
                : 'border-red-200 bg-red-50 text-red-800 dark:border-red-900/60 dark:bg-red-950/30 dark:text-red-200'
            }`}
          >
            {notice.text}
          </div>
        )}

        {deliveryError && !generating && (
          <div role="alert" className="rounded-lg border border-red-200 bg-red-50 px-3.5 py-2.5 text-xs text-red-800 dark:border-red-900/60 dark:bg-red-950/30 dark:text-red-200">
            <div className="flex items-start justify-between gap-2">
              <p className="font-medium">{t('memory.letter.generateFailed', { error: deliveryError })}</p>
              <button
                type="button"
                onClick={dismissDeliveryToast}
                aria-label={t('common.close')}
                className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded hover:bg-red-100 dark:hover:bg-red-900/40"
              >
                <X size={13} />
              </button>
            </div>
            <ErrorRecovery
              error={deliveryError}
              onRetry={() => {
                dismissDeliveryToast()
                void handleStartWrite()
              }}
            />
          </div>
        )}

        {loadError && (
          <div role="alert" className="rounded-lg border border-red-200 bg-red-50 px-3.5 py-2.5 text-xs text-red-800 dark:border-red-900/60 dark:bg-red-950/30 dark:text-red-200">
            <p>{t('memory.letter.loadFailed', { error: loadError })}</p>
            <ErrorRecovery
              error={loadError}
              onRetry={() => {
                clearLoadError()
                void loadOverview(selectedYear)
              }}
            />
          </div>
        )}

        {/* Main sanctuary stage */}
        {generating ? (
          <div className="letter-envelope-card px-8 py-14 text-center sm:px-14 sm:py-16">
            <svg viewBox="0 0 800 150" preserveAspectRatio="none" className="letter-envelope-flap" aria-hidden="true">
              <path d="M0 0 L400 132 L800 0" fill="none" stroke="var(--letter-paper-edge)" strokeWidth="1.2" />
            </svg>
            <div className="relative z-10 mx-auto flex max-w-[440px] flex-col items-center space-y-5">
              <div className="letter-medallion">
                <img src={logoUrl} alt="HiveDock" className="h-9 w-9 object-contain" />
              </div>

              <div className="space-y-2">
                <h2 className="letter-title text-xl">
                  {t('memory.letter.writingCardTitle', { year: progress?.year ?? selectedYear })}
                </h2>
                <p className="text-sm leading-6" style={{ color: 'var(--letter-ink-muted)' }}>
                  {progressText}
                </p>
              </div>

              <div className="w-full space-y-2">
                <div className="h-1.5 w-full overflow-hidden rounded-full" style={{ backgroundColor: 'var(--letter-quote-bg)' }}>
                  <div
                    className="h-full rounded-full transition-all duration-500 ease-out"
                    style={{ width: `${progressPercent}%`, backgroundColor: 'var(--letter-seal)' }}
                  />
                </div>
                <div className="flex items-center justify-between text-xs tabular-nums" style={{ color: 'var(--letter-ink-muted)' }}>
                  <span>{t('memory.letter.progressElapsed', { seconds: elapsedSeconds })}</span>
                  <span>{t('memory.letter.backgroundHint')}</span>
                </div>
              </div>

              <div className="letter-writing-pulse pt-1" aria-hidden="true">
                <span />
                <span />
                <span />
              </div>

              <button
                type="button"
                onClick={() => void cancelGeneration()}
                className="rounded-lg border px-4 py-1.5 text-xs font-medium hover:bg-[var(--letter-quote-bg)]"
                style={{ borderColor: 'var(--letter-paper-edge)', color: 'var(--letter-ink-muted)' }}
              >
                {t('memory.letter.cancelAction')}
              </button>
            </div>
          </div>
        ) : activeLetter ? (
          <LetterPaperView letter={activeLetter} fallbackDays={activeDays} onFlash={flash} />
        ) : (
          <div className="letter-envelope-card px-8 py-14 text-center sm:px-14 sm:py-20">
            <svg viewBox="0 0 800 150" preserveAspectRatio="none" className="letter-envelope-flap" aria-hidden="true">
              <path d="M0 0 L400 132 L800 0" fill="none" stroke="var(--letter-paper-edge)" strokeWidth="1.2" />
            </svg>
            <div className="relative z-10 mx-auto flex max-w-[460px] flex-col items-center space-y-5">
              <div className="letter-medallion h-16 w-16">
                <img src={logoUrl} alt="HiveDock" className="h-10 w-10 object-contain" />
              </div>

              <div className="space-y-2.5">
                <h2 className="letter-title">
                  {readiness === 'need_agent'
                    ? t('memory.letter.emptyTitleNeedAgent')
                    : readiness === 'need_agent_and_organize'
                      ? t('memory.letter.emptyTitleNeedAgentOrganize')
                      : readiness === 'need_organize'
                        ? t('memory.letter.emptyTitleNeedOrganize')
                        : readiness === 'need_scan'
                          ? t('memory.letter.emptyTitleNeedScan', { year: selectedYear })
                          : t('memory.letter.emptyTitle', { year: selectedYear })}
                </h2>
                <p className="text-sm leading-7" style={{ color: 'var(--letter-ink-muted)' }}>
                  {readiness === 'need_agent'
                    ? t('memory.letter.emptyBodyNeedAgent')
                    : readiness === 'need_agent_and_organize'
                      ? t('memory.letter.emptyBodyNeedAgentOrganize', { count: ledgerSessionCount })
                      : readiness === 'need_organize'
                        ? t('memory.letter.emptyBodyNeedOrganize', { count: ledgerSessionCount })
                        : readiness === 'need_scan'
                          ? t('memory.letter.emptyBodyNeedScan', { count: connectedAgentCount, year: selectedYear })
                          : activeDays > 0
                            ? t('memory.letter.emptyBodyReadyDays', { year: selectedYear, days: activeDays })
                            : t('memory.letter.emptyBodyReady', { year: selectedYear })}
                </p>
              </div>

              {hasMemories && providers.length > 1 && (
                <label className="flex w-full max-w-[290px] items-center justify-between gap-2 rounded-lg border px-3 py-1.5 text-xs" style={{ borderColor: 'var(--letter-paper-edge)', background: 'var(--letter-paper)' }}>
                  <span className="shrink-0" style={{ color: 'var(--letter-ink-muted)' }}>
                    {t('memory.letter.modelLabel')}
                  </span>
                  <select
                    value={selectedProviderId}
                    onChange={(e) => setSelectedProviderId(e.target.value)}
                    className="min-w-0 flex-1 bg-transparent text-right font-medium outline-none"
                    style={{ color: 'var(--letter-ink)' }}
                  >
                    {providers.map((p) => (
                      <option key={p.id} value={p.id} className="bg-[var(--app-surface)] text-[var(--app-text)]">
                        {p.name} · {p.model}
                      </option>
                    ))}
                  </select>
                </label>
              )}

              <div className="flex flex-col items-center gap-2.5 pt-2">
                {readiness === 'need_agent' ? (
                  <>
                    <button
                      type="button"
                      onClick={() => onOpenCapture?.()}
                      className="inline-flex items-center gap-2 rounded-lg px-5 py-2.5 text-sm font-semibold text-white transition-opacity hover:opacity-90"
                      style={{ backgroundColor: 'var(--letter-seal)' }}
                    >
                      <Plug size={15} />
                      {t('memory.letter.connectAgentAction')}
                    </button>
                    {!hasProvider && (
                      <button
                        type="button"
                        onClick={onOpenLlmSettings}
                        className="inline-flex items-center gap-1.5 text-xs font-medium hover:underline"
                        style={{ color: 'var(--letter-ink-muted)' }}
                      >
                        <Settings2 size={13} />
                        {t('memory.letter.alsoConnectModelHint')}
                      </button>
                    )}
                  </>
                ) : readiness === 'need_agent_and_organize' ? (
                  <>
                    <button
                      type="button"
                      onClick={() => onOpenCapture?.()}
                      className="inline-flex items-center gap-2 rounded-lg px-5 py-2.5 text-sm font-semibold text-white transition-opacity hover:opacity-90"
                      style={{ backgroundColor: 'var(--letter-seal)' }}
                    >
                      <Plug size={15} />
                      {t('memory.letter.connectAgentAction')}
                    </button>
                    <button
                      type="button"
                      onClick={() => (!hasProvider ? onOpenLlmSettings() : onOpenPendingMemories?.())}
                      className="inline-flex items-center gap-1.5 text-xs font-medium hover:underline"
                      style={{ color: 'var(--letter-ink-muted)' }}
                    >
                      {!hasProvider ? <Settings2 size={13} /> : <Brain size={13} />}
                      {!hasProvider
                        ? t('memory.letter.openModelSettings')
                        : t('memory.letter.openPendingMemoriesAction')}
                    </button>
                  </>
                ) : readiness === 'need_organize' ? (
                  <>
                    <button
                      type="button"
                      onClick={() => (!hasProvider ? onOpenLlmSettings() : onOpenPendingMemories?.())}
                      className="inline-flex items-center gap-2 rounded-lg px-5 py-2.5 text-sm font-semibold text-white transition-opacity hover:opacity-90"
                      style={{ backgroundColor: 'var(--letter-seal)' }}
                    >
                      {!hasProvider ? <Settings2 size={15} /> : <Brain size={15} />}
                      {!hasProvider
                        ? t('memory.letter.openModelSettings')
                        : t('memory.letter.openPendingMemoriesAction')}
                    </button>
                    <button
                      type="button"
                      disabled={scanningLedger}
                      onClick={() => void handleScanLedger()}
                      className="inline-flex items-center gap-1.5 text-xs font-medium hover:underline disabled:opacity-50"
                      style={{ color: 'var(--letter-ink-muted)' }}
                    >
                      {scanningLedger ? <Loader2 size={13} className="animate-spin" /> : <RefreshCw size={13} />}
                      {scanningLedger
                        ? t('memory.letter.scanningLocalLedger')
                        : t('memory.letter.scanLocalLedgerAction')}
                    </button>
                  </>
                ) : readiness === 'need_scan' ? (
                  <>
                    <button
                      type="button"
                      disabled={scanningLedger}
                      onClick={() => void handleScanLedger()}
                      className="inline-flex items-center gap-2 rounded-lg px-5 py-2.5 text-sm font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-60"
                      style={{ backgroundColor: 'var(--letter-seal)' }}
                    >
                      {scanningLedger ? <Loader2 size={15} className="animate-spin" /> : <RefreshCw size={15} />}
                      {scanningLedger
                        ? t('memory.letter.scanningLocalLedger')
                        : t('memory.letter.scanLocalLedgerAction')}
                    </button>
                    <button
                      type="button"
                      onClick={() => onOpenCapture?.()}
                      className="inline-flex items-center gap-1.5 text-xs font-medium hover:underline"
                      style={{ color: 'var(--letter-ink-muted)' }}
                    >
                      <Plug size={13} />
                      {t('memory.letter.checkCaptureDirsAction')}
                    </button>
                  </>
                ) : readiness === 'need_model' ? (
                  <button
                    type="button"
                    onClick={onOpenLlmSettings}
                    className="inline-flex items-center gap-2 rounded-lg px-5 py-2.5 text-sm font-semibold text-white transition-opacity hover:opacity-90"
                    style={{ backgroundColor: 'var(--letter-seal)' }}
                  >
                    <Settings2 size={15} />
                    {t('memory.letter.openModelSettings')}
                  </button>
                ) : (
                  <button
                    type="button"
                    onClick={() => void handleStartWrite()}
                    className="inline-flex items-center gap-2 rounded-lg px-6 py-2.5 text-sm font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-45"
                    style={{ backgroundColor: 'var(--letter-seal)' }}
                  >
                    <Mail size={15} />
                    {t('memory.letter.generateAction', { year: selectedYear })}
                  </button>
                )}
              </div>

              <p className="text-[11px]" style={{ color: 'var(--letter-ink-muted)' }}>
                {t('memory.letter.emptyMeta')}
              </p>
            </div>
          </div>
        )}
      </div>
    </div>
  )
})
