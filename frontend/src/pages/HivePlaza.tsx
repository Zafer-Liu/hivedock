import { memo, useCallback, useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { BookmarkCheck, Compass, Loader2, PenSquare, RefreshCw, X } from 'lucide-react'
import { PlazaAccountBar, PlazaSignInPanel } from '../features/plaza/PlazaAccountPanel'
import { PlazaLibrary } from '../features/plaza/PlazaLibrary'
import { PlazaComposer } from '../features/plaza/PlazaComposer'
import { PlazaDiscover } from '../features/plaza/PlazaDiscover'
import { plazaNoticeWarningClass, plazaSecondarySmBtnClass } from '../features/plaza/styles'
import type { HivePlazaAccount, PlazaInstalledCard } from '../types/plaza'
import { plazaApi } from '../features/plaza/api'

type PlazaTab = 'discover' | 'library' | 'compose'

/** 蜂巢广场：必须先登录 AI 时刻账号再使用；登录后可浏览「发现」、管理「已获取」或「发布」卡片。 */
export const HivePlaza = memo(function HivePlaza({ onOpenSkills }: {
  onOpenSkills?: () => void
}) {
  const { t } = useTranslation()
  const tabsId = useId()
  const scrollHostRef = useRef<HTMLDivElement>(null)
  const [account, setAccount] = useState<HivePlazaAccount | null>(null)
  const [verifying, setVerifying] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [tab, setTab] = useState<PlazaTab>('discover')
  const [acquiredCount, setAcquiredCount] = useState<number | null>(null)
  const [libraryVersion, setLibraryVersion] = useState(0)
  const [pendingEditCard, setPendingEditCard] = useState<PlazaInstalledCard | null>(null)

  const refreshAcquiredCount = useCallback(async () => {
    try {
      const list = await plazaApi.cardList()
      setAcquiredCount(list.length)
    } catch {
      /* 计数失败不阻塞页面 */
    }
  }, [])

  const load = useCallback(async (isCancelled: () => boolean = () => false) => {
    setNotice(null)
    let local: HivePlazaAccount
    try {
      local = await plazaApi.account()
    } catch (cause) {
      if (!isCancelled()) setNotice(t('plaza.loadFailed', { error: String(cause) }))
      return
    }
    if (isCancelled()) return
    setAccount(local)
    if (!local.signed_in) return
    // 本地登录状态先展示，再向服务端校验；离线时保留登录状态，只提示连接失败。
    setVerifying(true)
    try {
      const verified = await plazaApi.verify()
      if (isCancelled()) return
      setAccount(verified)
      if (verified.session_expired) setNotice(t('plaza.sessionExpired'))
    } catch (cause) {
      if (!isCancelled()) setNotice(t('plaza.verifyFailed', { error: String(cause) }))
    } finally {
      if (!isCancelled()) setVerifying(false)
    }
  }, [t])

  useEffect(() => {
    let cancelled = false
    void load(() => cancelled)
    return () => { cancelled = true }
    // 只在进入页面时读取一次；语言切换不需要重新校验登录状态。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  useEffect(() => {
    if (account?.signed_in) {
      void refreshAcquiredCount()
    } else {
      setAcquiredCount(null)
      setPendingEditCard(null)
    }
  }, [account?.signed_in, refreshAcquiredCount])

  const changeAccount = useCallback((next: HivePlazaAccount) => {
    setNotice(null)
    setAccount(next)
  }, [])

  const handleLibraryMutated = useCallback(() => {
    setLibraryVersion((value) => value + 1)
    void refreshAcquiredCount()
  }, [refreshAcquiredCount])

  const scrollToTop = useCallback(() => {
    scrollHostRef.current?.scrollTo({ top: 0, behavior: 'smooth' })
  }, [])

  const handleEditFromLibrary = useCallback((card: PlazaInstalledCard) => {
    setPendingEditCard(card)
    setTab('compose')
    scrollToTop()
  }, [scrollToTop])

  const signedIn = Boolean(account?.signed_in)
  const tabs: Array<{ id: PlazaTab; label: string; icon: typeof Compass; badge?: number | null }> = [
    { id: 'discover', label: 'plaza.tabDiscover', icon: Compass },
    { id: 'library', label: 'plaza.tabLibrary', icon: BookmarkCheck, badge: acquiredCount },
    { id: 'compose', label: 'plaza.tabCompose', icon: PenSquare },
  ]

  const accountKey = `${signedIn ? 'in' : 'out'}:${account?.server_url ?? ''}:${account?.email ?? ''}`

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-col bg-[var(--app-canvas)]">
      <header className={`fluent-page-header shrink-0 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] pt-5 ${signedIn ? '' : 'pb-5'}`}>
        <div className="flex flex-wrap items-start justify-between gap-4">
          <div className="min-w-0 flex-1">
            <h1 className="font-semibold text-[var(--app-text)]">{t('plaza.title')}</h1>
            <p className="mt-1 max-w-3xl text-sm text-[var(--app-secondary)]">{t('plaza.subtitle')}</p>
          </div>
          {signedIn && account && (
            <PlazaAccountBar account={account} verifying={verifying} onAccountChange={changeAccount} />
          )}
        </div>

        {signedIn && (
          <nav role="tablist" aria-label={t('plaza.tabsLabel')} className="mt-4 flex items-center gap-1">
            {tabs.map(({ id, label, icon: Icon, badge }) => {
              const active = tab === id
              return (
                <button
                  key={id}
                  type="button"
                  role="tab"
                  id={`${tabsId}-${id}-tab`}
                  aria-selected={active}
                  aria-controls={`${tabsId}-${id}-panel`}
                  onClick={() => {
                    setTab(id)
                    scrollHostRef.current?.scrollTo({ top: 0 })
                  }}
                  className={`relative -mb-px inline-flex items-center gap-2 border-b-2 px-3.5 py-2.5 text-sm font-medium transition focus-visible:outline-2 focus-visible:outline-[var(--app-focus)] ${
                    active
                      ? 'border-[var(--app-accent)] text-[var(--app-text)]'
                      : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'
                  }`}
                >
                  <Icon className={`h-4 w-4 ${active ? 'text-[var(--app-accent)]' : ''}`} aria-hidden="true" />
                  <span>{t(label)}</span>
                  {typeof badge === 'number' && badge > 0 && (
                    <span className={`rounded-full px-1.5 py-0.5 text-[11px] leading-none tabular-nums ${
                      active
                        ? 'bg-[var(--app-accent-soft)] text-[var(--app-accent)]'
                        : 'bg-[var(--app-layer)] text-[var(--app-secondary)]'
                    }`}>
                      {badge}
                    </span>
                  )}
                </button>
              )
            })}
          </nav>
        )}
      </header>

      {notice && (
        <div role="status" className="mx-[var(--app-page-gutter)] mt-4 shrink-0">
          <div className={plazaNoticeWarningClass}>
            <span>{notice}</span>
            <button
              type="button"
              onClick={() => setNotice(null)}
              aria-label={t('plaza.dismissNotice')}
              className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded text-current opacity-70 transition hover:opacity-100"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      )}

      <div ref={scrollHostRef} className="min-h-0 flex-1 overflow-y-auto px-[var(--app-page-gutter)] py-6">
        {account === null ? (
          <div className="flex min-h-full flex-col items-center justify-center gap-3 py-12 text-sm text-[var(--app-secondary)]">
            {notice ? (
              <button type="button" onClick={() => { void load() }} className={plazaSecondarySmBtnClass}>
                <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                <span>{t('common.reload')}</span>
              </button>
            ) : (
              <div role="status" className="flex items-center gap-2">
                <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                <span>{t('plaza.verifying')}</span>
              </div>
            )}
          </div>
        ) : !account.signed_in ? (
          <div className="flex min-h-full items-center justify-center py-4">
            <PlazaSignInPanel account={account} onAccountChange={changeAccount} />
          </div>
        ) : (
          <div role="tabpanel" id={`${tabsId}-${tab}-panel`} aria-labelledby={`${tabsId}-${tab}-tab`}>
            {tab === 'discover' ? (
              <PlazaDiscover
                accountKey={accountKey}
                libraryVersion={libraryVersion}
                onLibraryMutated={handleLibraryMutated}
                onOpenSkills={onOpenSkills}
                onPageChange={scrollToTop}
              />
            ) : tab === 'library' ? (
              <PlazaLibrary
                libraryVersion={libraryVersion}
                onLibraryMutated={handleLibraryMutated}
                onGoDiscover={() => setTab('discover')}
                onEditCard={handleEditFromLibrary}
                onOpenSkills={onOpenSkills}
              />
            ) : (
              <PlazaComposer
                initialEditCard={pendingEditCard}
                onConsumedInitialEdit={() => setPendingEditCard(null)}
                onLibraryMutated={handleLibraryMutated}
                onScrollTop={scrollToTop}
              />
            )}
          </div>
        )}
      </div>
    </div>
  )
})
