import { memo } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowLeft } from 'lucide-react'
import { MemoryBreadcrumb } from '../components/MemoryBreadcrumb'
import { MemoryDreamingPanel } from '../components/MemoryDreamingPanel'
import { useMemoryFields } from '../store/memoryStore'

export const MemoryDreaming = memo(function MemoryDreaming({ onBack, active }: { onBack: () => void; active: boolean }) {
  const { t } = useTranslation()
  const { invalidateMemoryViews } = useMemoryFields('invalidateMemoryViews')
  return <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-[var(--app-canvas)] text-[var(--app-text)]">
    <div className="app-page-fluid flex min-h-0 flex-1 flex-col py-5 lg:py-6">
      <header className="fluent-page-header mb-4 flex items-start gap-3">
        <button type="button" onClick={onBack} aria-label={t('memory.title')} title={t('memory.title')}
          className="app-icon-button mt-0.5">
          <ArrowLeft size={19} aria-hidden="true" />
        </button>
        <div className="min-w-0">
          <MemoryBreadcrumb currentKey="nav.memoryDreaming" onBack={onBack} />
          <h1 className="mt-1">{t('nav.memoryDreaming')}</h1>
        </div>
      </header>
      <MemoryDreamingPanel active={active} onChanged={invalidateMemoryViews} />
    </div>
  </div>
})
