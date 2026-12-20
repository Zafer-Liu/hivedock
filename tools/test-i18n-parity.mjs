import assert from 'node:assert/strict'
import { test } from 'node:test'
import zh from '../frontend/src/i18n/locales/zh.ts'
import en from '../frontend/src/i18n/locales/en.ts'

function flatten(obj, prefix = '', out = {}) {
  for (const [key, value] of Object.entries(obj)) {
    const path = prefix ? `${prefix}.${key}` : key
    if (value !== null && typeof value === 'object' && !Array.isArray(value)) {
      flatten(value, path, out)
    } else {
      out[path] = value
    }
  }
  return out
}

function placeholders(value) {
  return new Set(
    [...String(value).matchAll(/\{\{\s*([^}\s]+)\s*\}\}/g)].map((match) => match[1]),
  )
}

test('zh and en locales define the exact same top-level sections', () => {
  const zhSections = Object.keys(zh).sort()
  const enSections = Object.keys(en).sort()
  assert.deepEqual(enSections, zhSections)
})

test('zh and en locales have identical flattened leaf keys', () => {
  const zhFlat = flatten(zh)
  const enFlat = flatten(en)
  const missingInEn = Object.keys(zhFlat).filter((key) => !(key in enFlat))
  const missingInZh = Object.keys(enFlat).filter((key) => !(key in zhFlat))
  assert.deepEqual(missingInEn, [], `Keys missing in en.ts: ${missingInEn.join(', ')}`)
  assert.deepEqual(missingInZh, [], `Keys missing in zh.ts: ${missingInZh.join(', ')}`)
})

test('all leaf locale values are non-empty strings with matching types', () => {
  const zhFlat = flatten(zh)
  const enFlat = flatten(en)
  const invalid = []
  for (const key of Object.keys(zhFlat)) {
    if (typeof zhFlat[key] !== 'string' || zhFlat[key].trim().length === 0) {
      invalid.push(`zh:${key}`)
    }
    if (typeof enFlat[key] !== 'string' || enFlat[key].trim().length === 0) {
      invalid.push(`en:${key}`)
    }
    if (typeof zhFlat[key] !== typeof enFlat[key]) {
      invalid.push(`type:${key}`)
    }
  }
  assert.deepEqual(invalid, [], `Invalid locale entries: ${invalid.join(', ')}`)
})

test('zh and en locales use the same unique interpolation placeholders per key', () => {
  const zhFlat = flatten(zh)
  const enFlat = flatten(en)
  const mismatches = []
  for (const key of Object.keys(zhFlat)) {
    if (!(key in enFlat)) continue
    const zhVars = [...placeholders(zhFlat[key])].sort()
    const enVars = [...placeholders(enFlat[key])].sort()
    if (zhVars.join(',') !== enVars.join(',')) {
      mismatches.push({ key, zh: zhVars, en: enVars })
    }
  }
  assert.deepEqual(mismatches, [], `Placeholder mismatches: ${JSON.stringify(mismatches)}`)
})
