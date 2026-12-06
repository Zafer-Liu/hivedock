import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import './i18n'
import App from './App.tsx'
import { ThemeProvider, applyThemeToDocument, getInitialTheme } from './theme.tsx'
import { ErrorBoundary } from './components/ErrorBoundary'

// Apply the initial theme (saved choice, else OS preference) before first render to avoid flash
applyThemeToDocument(getInitialTheme())

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <ThemeProvider>
      <ErrorBoundary>
        <App />
      </ErrorBoundary>
    </ThemeProvider>
  </StrictMode>,
)
