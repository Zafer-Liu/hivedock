import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, Hexagon, Moon, Sun } from 'lucide-react'
import { useTheme, type Theme } from '../theme'
import { THEME_OPTIONS } from './ThemeSettings'

export function ThemeSwitcher() {
  const { t } = useTranslation()
  const { theme, setTheme } = useTheme()
  const [open, setOpen] = useState(false)
  const [menuPos, setMenuPos] = useState<{ left: number; bottom: number }>({ left: 12, bottom: 52 })
  const containerRef = useRef<HTMLDivElement>(null)
  const buttonRef = useRef<HTMLButtonElement>(null)

  useEffect(() => {
    if (!open) return
    const onPointerDown = (event: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(event.target as Node)) {
        setOpen(false)
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        setOpen(false)
        buttonRef.current?.focus()
      }
    }
    document.addEventListener('mousedown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('mousedown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [open])

  function handleToggleOpen() {
    if (!open && buttonRef.current) {
      const rect = buttonRef.current.getBoundingClientRect()
      const menuWidth = 188
      const left = Math.max(8, Math.min(rect.left, window.innerWidth - menuWidth - 8))
      const bottom = Math.max(8, window.innerHeight - rect.top + 6)
      setMenuPos({ left, bottom })
    }
    setOpen((current) => !current)
  }

  function handleSelect(next: Theme) {
    setTheme(next)
    setOpen(false)
  }

  const currentOption = THEME_OPTIONS.find((item) => item.id === theme) ?? THEME_OPTIONS[0]
  const buttonLabel = `${t('app.switchTheme')}: ${t(currentOption.nameKey)}`

  return (
    <div ref={containerRef} className="relative">
      <button
        ref={buttonRef}
        type="button"
        onClick={handleToggleOpen}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={buttonLabel}
        title={buttonLabel}
        className="app-icon-button"
      >
        {theme === 'hive-light' || theme === 'hive-dark' ? (
          <Hexagon size={16} className="text-[var(--app-accent)]" />
        ) : theme === 'dark' ? (
          <Moon size={16} />
        ) : (
          <Sun size={16} />
        )}
      </button>

      {open && (
        <div
          role="menu"
          aria-label={t('app.switchTheme')}
          style={{ left: menuPos.left, bottom: menuPos.bottom }}
          className="fixed z-50 w-[188px] rounded-lg border border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-1 shadow-[var(--app-menu-shadow)]"
        >
          {THEME_OPTIONS.map((option) => {
            const selected = theme === option.id
            return (
              <button
                key={option.id}
                type="button"
                role="menuitemradio"
                aria-checked={selected}
                onClick={() => handleSelect(option.id)}
                className={`flex w-full items-center gap-2.5 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors ${
                  selected
                    ? 'bg-[var(--app-accent-soft)] font-semibold text-[var(--app-text)]'
                    : 'text-[var(--app-text)] hover:bg-[var(--app-hover)]'
                }`}
              >
                <span
                  className="flex h-4 w-4 shrink-0 items-center justify-center rounded-full border"
                  style={{ backgroundColor: option.canvas, borderColor: option.stroke }}
                  aria-hidden="true"
                >
                  <span className="h-2 w-2 rounded-full" style={{ backgroundColor: option.accent }} />
                </span>
                <span className="min-w-0 flex-1 truncate">{t(option.nameKey)}</span>
                {selected && <Check size={13} className="shrink-0 text-[var(--app-accent)]" />}
              </button>
            )
          })}
        </div>
      )}
    </div>
  )
}
