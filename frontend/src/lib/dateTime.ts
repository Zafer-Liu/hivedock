import { intlLocale } from '../i18n'

/**
 * Rust serializes UTC timestamps with nanosecond precision. Normalize to
 * JavaScript millisecond precision before parsing so WebView variants do not
 * fall back to exposing the raw RFC3339 string.
 */
function parseRustTimestamp(value: string): Date | null {
  const normalized = value.trim().replace(/(\.\d{3})\d+(?=(Z|[+-]\d{2}:\d{2})$)/, '$1')
  const date = new Date(normalized)
  return Number.isNaN(date.getTime()) ? null : date
}

export function formatLocalDateTime(value: string): string {
  const date = parseRustTimestamp(value)
  return date
    ? new Intl.DateTimeFormat(intlLocale(), {
      year: 'numeric', month: '2-digit', day: '2-digit',
      hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
    }).format(date)
    : value
}

export function formatLocalDateMinute(value: string): string {
  const date = parseRustTimestamp(value)
  return date
    ? new Intl.DateTimeFormat(intlLocale(), {
      year: 'numeric', month: '2-digit', day: '2-digit',
      hour: '2-digit', minute: '2-digit',
    }).format(date)
    : value
}

export function formatShortDateTime(value: string): string {
  const date = parseRustTimestamp(value)
  return date
    ? new Intl.DateTimeFormat(intlLocale(), {
      month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hour12: false,
    }).format(date)
    : value
}
