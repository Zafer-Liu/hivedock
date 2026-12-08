import { memo, useCallback, useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { BookmarkCheck, Compass, LogIn, PenSquare, X } from 'lucide-react'
import { PlazaAccountBar, PlazaSignInModal } from '../features/plaza/PlazaAccountPanel'
import { PlazaLibrary } from '../features/plaza/PlazaLibrary'
import { PlazaComposer } from '../features/plaza/PlazaComposer'
import { PlazaDiscover } from '../features/plaza/PlazaDiscover'
import { plazaNoticeWarningClass, plazaSecondarySmBtnClass } from '../features/plaza/styles'
import type { HivePlazaAccount, PlazaInstalledCard } from '../types/plaza'
import { plazaApi } from '../features/plaza/api'

type PlazaTab = 'discover' | 'library' | 'compose'

/** 蜂巢广场：「发现」浏览社区卡片与官方技能；「已获取」管理本机卡片；「发布」创作或更新卡片。
 *  账号用于在线发布、点赞、收藏与评论；本地导入与获取不需要登录。 */
export const HivePlaza = memo(function HivePlaza({ onOpenSkills }: {
  onOpenSkills?: () => void
}) {
  const { t } = useTranslation()
  const tabsId = useId()
  const scrollHostRef = useRef<HTMLDivElement>(null)
  const [account, setAccount] = useState<HivePlazaAccount | null>(null)
  const [verifying, setVerifying] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [showSignIn, setShowSignIn] = useState(false)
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
    void refreshAcquiredCount()
    return () => { cancelled = true }
    // 只在进入页面时读取一次；语言切换不需要重新校验登录状态。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const changeAccount = useCallback((next: HivePlazaAccount) => {
    setNotice(null)
    setAccount(next)
    if (next.signed_in) setShowSignIn(false)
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

  const openSignIn = useCallback(() => {
    if (account && !account.signed_in) setShowSignIn(true)
  }, [account])

  const tabs: Array<{ id: PlazaTab; label: string; icon: typeof Compass; badge?: number | null }> = [
    { id: 'discover', label: 'plaza.tabDiscover', icon: Compass },
    { id: 'library', label: 'plaza.tabLibrary', icon: BookmarkCheck, badge: acquiredCount },
    { id: 'compose', label: 'plaza.tabCompose', icon: PenSquare },
  ]

  const accountKey = `${account?.signed_in ? 'in' : 'out'}:${account?.server_url ?? ''}:${account?.email ?? ''}`

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-col bg-[var(--app-canvas)]">
      <header className="fluent-page-header shrink-0 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] pt-5">
        <div className="flex flex-wrap items-start justify-between gap-4">
          <div className="min-w-0 flex-1">
            <h1 className="font-semibold text-[var(--app-text)]">{t('plaza.title')}</h1>
            <p className="mt-1 max-w-3xl text-sm text-[var(--app-secondary)]">{t('plaza.subtitle')}</p>
          </div>
          {account?.signed_in ? (
            <PlazaAccountBar account={account} verifying={verifying} onAccountChange={changeAccount} />
          ) : account && (
            <button
              type="button"
              onClick={() => setShowSignIn(true)}
              className={plazaSecondarySmBtnClass}
            >
              <LogIn className="h-3.5 w-3.5" aria-hidden="true" />
              {t('plaza.signInAction')}
            </button>
          )}
        </div>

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
        <div role="tabpanel" id={`${tabsId}-${tab}-panel`} aria-labelledby={`${tabsId}-${tab}-tab`}>
          {tab === 'discover' ? (
            <PlazaDiscover
              account={account}
              accountKey={accountKey}
              libraryVersion={libraryVersion}
              onLibraryMutated={handleLibraryMutated}
              onOpenSignIn={openSignIn}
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
              account={account}
              initialEditCard={pendingEditCard}
              onConsumedInitialEdit={() => setPendingEditCard(null)}
              onLibraryMutated={handleLibraryMutated}
              onOpenSignIn={openSignIn}
              onScrollTop={scrollToTop}
            />
          )}
        </div>
      </div>

      {showSignIn && account && !account.signed_in && (
        <PlazaSignInModal
          account={account}
          onAccountChange={changeAccount}
          onClose={() => setShowSignIn(false)}
        />
      )}
    </div>
  )
})
