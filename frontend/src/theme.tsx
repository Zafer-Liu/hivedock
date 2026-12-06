import { createContext, useContext, useEffect, useState } from 'react'

export type Theme = 'hive-light' | 'hive-dark' | 'light' | 'dark'

export const THEME_ORDER: readonly Theme[] = ['hive-light', 'hive-dark', 'light', 'dark']

export function isDarkTheme(theme: Theme): boolean {
  return theme === 'dark' || theme === 'hive-dark'
}

export function isValidTheme(value: string | null): value is Theme {
  return value === 'hive-light' || value === 'hive-dark' || value === 'light' || value === 'dark'
}

export function applyThemeToDocument(theme: Theme): void {
  const root = document.documentElement
  root.dataset.theme = theme
  root.classList.toggle('dark', isDarkTheme(theme))
}

export function nextThemeInOrder(theme: Theme): Theme {
  const index = THEME_ORDER.indexOf(theme)
  return THEME_ORDER[(index + 1) % THEME_ORDER.length]
}

interface ThemeContextValue {
  theme: Theme
  isDark: boolean
  setTheme: (next: Theme) => void
  toggle: () => void
}

const ThemeCtx = createContext<ThemeContextValue>({
  theme: 'hive-light',
  isDark: false,
  setTheme: () => {},
  toggle: () => {},
})

/**
 * A stored choice always wins (including existing users' saved 'light' / 'dark').
 * Only when nothing is stored does a fresh install follow the OS colour scheme
 * using the signature HiveDock palette.
 */
export function getInitialTheme(): Theme {
  const stored = localStorage.getItem('theme')
  if (isValidTheme(stored)) return stored
  const prefersDark = typeof window !== 'undefined' && typeof window.matchMedia === 'function' &&
    window.matchMedia('(prefers-color-scheme: dark)').matches
  return prefersDark ? 'hive-dark' : 'hive-light'
}

export function ThemeProvider({ children }: { children: React.ReactNode }) {
  const [theme, setThemeState] = useState<Theme>(getInitialTheme)

  useEffect(() => {
    applyThemeToDocument(theme)
  }, [theme])

  function setTheme(next: Theme) {
    setThemeState(next)
    localStorage.setItem('theme', next)
  }

  function toggle() {
    setTheme(nextThemeInOrder(theme))
  }

  return (
    <ThemeCtx.Provider value={{ theme, isDark: isDarkTheme(theme), setTheme, toggle }}>
      {children}
    </ThemeCtx.Provider>
  )
}

export function useTheme() {
  return useContext(ThemeCtx)
}
