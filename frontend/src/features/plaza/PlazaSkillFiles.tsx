import { useTranslation } from 'react-i18next'
import { Paperclip, X } from 'lucide-react'
import type { PlazaSkillFile } from '../../types/plaza'
import { plazaGhostBtnClass } from './styles'

/** 附件一律展示源码，不按 HTML 或 Markdown 渲染。 */
export function PlazaSkillFiles({ files, onRemove }: {
  files: PlazaSkillFile[]
  onRemove?: (path: string) => void
}) {
  const { t } = useTranslation()
  if (!files.length) return null
  return (
    <section className="min-w-0 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)]">
      <h4 className="flex items-center gap-1.5 px-3 py-2 text-xs font-semibold text-[var(--app-text)]">
        <Paperclip className="h-3.5 w-3.5" aria-hidden="true" />
        {t('plaza.skillFiles', { count: files.length })}
      </h4>
      <div className="max-h-72 overflow-y-auto">
        {files.map((file) => (
          <div key={file.path} className="flex items-start gap-1 border-t border-[var(--app-stroke)] px-3 text-xs">
            <details className="min-w-0 flex-1 py-2">
              <summary className="cursor-pointer break-all font-mono text-[var(--app-text)]">{file.path}</summary>
              <pre className="mt-2 max-h-52 overflow-auto rounded bg-[var(--app-layer)] p-2 leading-5 text-[var(--app-text)]">{file.content}</pre>
            </details>
            {onRemove && (
              <button type="button" className={plazaGhostBtnClass} onClick={() => onRemove(file.path)} aria-label={t('plaza.removeSkillFile', { path: file.path })}>
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
          </div>
        ))}
      </div>
    </section>
  )
}
