import { Check } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useTheme, type Theme } from '../theme'

interface ThemePreviewOption {
  id: Theme
  nameKey: string
  descKey: string
  canvas: string
  surface: string
  stroke: string
  accent: string
  accentSoft: string
  ink: string
  muted: string
}

export const THEME_OPTIONS: readonly ThemePreviewOption[] = [
  {
    id: 'hive-light',
    nameKey: 'settings.theme.hiveLight',
    descKey: 'settings.theme.hiveLightDesc',
    canvas: '#f6f1e7',
    surface: '#fffdf9',
    stroke: '#e6d8c3',
    accent: '#b45309',
    accentSoft: '#fef3c7',
    ink: '#22190f',
    muted: '#8c765c',
  },
  {
    id: 'hive-dark',
    nameKey: 'settings.theme.hiveDark',
    descKey: 'settings.theme.hiveDarkDesc',
    canvas: '#120e08',
    surface: '#1a140c',
    stroke: '#3a2d1c',
    accent: '#fbbf24',
    accentSoft: '#3b280c',
    ink: '#f6efe4',
    muted: '#9f8c73',
  },
  {
    id: 'light',
    nameKey: 'settings.theme.classicLight',
    descKey: 'settings.theme.classicLightDesc',
    canvas: '#f3f3f3',
    surface: '#ffffff',
    stroke: '#e5e5e5',
    accent: '#0067c0',
    accentSoft: '#deecf9',
    ink: '#1b1b1b',
    muted: '#737373',
  },
  {
    id: 'dark',
    nameKey: 'settings.theme.classicDark',
    descKey: 'settings.theme.classicDarkDesc',
    canvas: '#202020',
    surface: '#272727',
    stroke: '#3c3c3c',
    accent: '#60cdff',
    accentSoft: '#163547',
    ink: '#f5f5f5',
    muted: '#9e9e9e',
  },
]

export function ThemeSettings() {
  const { t } = useTranslation()
  const { theme, setTheme } = useTheme()

  return (
    <div
      role="radiogroup"
      aria-label={t('settings.theme.title')}
      className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4"
    >
      {THEME_OPTIONS.map((option) => {
        const selected = theme === option.id
        return (
          <button
            key={option.id}
            type="button"
            role="radio"
            aria-checked={selected}
            onClick={() => setTheme(option.id)}
            className={`group flex flex-col rounded-xl border p-2.5 text-left transition-colors ${
              selected
                ? 'border-[var(--app-accent)] bg-[var(--app-accent-soft)]'
                : 'border-[var(--app-stroke)] bg-[var(--app-surface)] hover:border-[var(--app-control-bottom)] hover:bg-[var(--app-hover)]'
            }`}
          >
            {/* Mini workspace preview using the theme's authentic palette */}
            <div
              className="relative flex h-20 w-full overflow-hidden rounded-lg border p-1.5"
              style={{ backgroundColor: option.canvas, borderColor: option.stroke }}
              aria-hidden="true"
            >
              {/* Mini sidebar */}
              <div className="flex w-[30%] shrink-0 flex-col gap-1.5 pr-1.5 pt-1">
                <div className="flex items-center gap-1">
                  <span className="h-2.5 w-2.5 rounded-sm" style={{ backgroundColor: option.accent }} />
                  <span className="h-1.5 w-7 rounded-full" style={{ backgroundColor: option.ink, opacity: 0.7 }} />
                </div>
                <div
                  className="relative flex items-center rounded px-1 py-1"
                  style={{ backgroundColor: option.accentSoft }}
                >
                  <span className="absolute left-0 h-2 w-0.5 rounded-full" style={{ backgroundColor: option.accent }} />
                  <span className="h-1 w-8 rounded-full" style={{ backgroundColor: option.ink, opacity: 0.85 }} />
                </div>
                <div className="px-1">
                  <span className="block h-1 w-6 rounded-full" style={{ backgroundColor: option.muted, opacity: 0.55 }} />
                </div>
              </div>
              {/* Mini framed content pane */}
              <div
                className="flex flex-1 flex-col justify-between rounded-md border p-2"
                style={{ backgroundColor: option.surface, borderColor: option.stroke }}
              >
                <div className="space-y-1.5">
                  <div className="h-2 w-12 rounded-full" style={{ backgroundColor: option.ink, opacity: 0.85 }} />
                  <div className="h-1.5 w-16 rounded-full" style={{ backgroundColor: option.muted, opacity: 0.45 }} />
                </div>
                <div className="flex items-center gap-1.5">
                  <span className="h-3 w-8 rounded" style={{ backgroundColor: option.accent }} />
                  <span
                    className="h-3 w-6 rounded border"
                    style={{ borderColor: option.stroke, backgroundColor: option.canvas }}
                  />
                </div>
              </div>
            </div>

            <div className="mt-2.5 flex items-center justify-between gap-2 px-0.5">
              <div className="min-w-0">
                <p className="truncate text-sm font-semibold text-[var(--app-text)]">
                  {t(option.nameKey)}
                </p>
                <p className="mt-0.5 truncate text-xs text-[var(--app-secondary)]">
                  {t(option.descKey)}
                </p>
              </div>
              <span
                className={`flex h-5 w-5 shrink-0 items-center justify-center rounded-full border transition-colors ${
                  selected
                    ? 'border-[var(--app-accent)] bg-[var(--app-accent)] text-[var(--app-canvas)]'
                    : 'border-[var(--app-control-stroke)] bg-transparent text-transparent'
                }`}
              >
                <Check size={12} strokeWidth={2.5} />
              </span>
            </div>
          </button>
        )
      })}
    </div>
  )
}
