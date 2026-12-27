import assert from 'node:assert/strict'
import { test } from 'node:test'
import { selectGraphMemories } from '../frontend/src/features/memory-graph/selectGraphMemories.ts'
import { extractKeywordCorpus } from '../frontend/src/features/memory-graph/extractKeywords.ts'
import { buildGraphTopology } from '../frontend/src/features/memory-graph/buildGraphTopology.ts'
import {
  dreamDisplayStatus,
  isDreamReviewActive,
  isDreamScreening,
  wasSliceBreak,
} from '../frontend/src/lib/dreamingStatus.ts'
import {
  buildVirtualLayout,
  virtualRowAt,
  virtualWindow,
} from '../frontend/src/lib/virtualListLayout.ts'
import {
  createBrowseSection,
  createMemoryBrowseInventory,
} from '../frontend/src/lib/memoryBrowseInventory.ts'
import {
  letterReadingStats,
  formatMonthSpan,
  parseLetterBlocks,
  selectActiveLetterId,
  defaultPosterThemeForAppTheme,
  shouldShowAnnualInvite,
  stripLeadingH1,
  formatWarmDate,
  letterNonPunctuationCount,
  resolveAnnualLetterReadiness,
} from '../frontend/src/lib/annualLetterFormat.ts'

test('Memory Hive filters before counting keywords, linking domains and sampling sources', () => {
  const atlas = { id: 'atlas', name: 'Atlas' }
  const beacon = { id: 'beacon', name: 'Beacon' }
  const memories = [
    { id: 'kept', memory: 'orchard', durability: 'long_term', domains: [atlas, beacon] },
    { id: 'temp', memory: 'orchard willow', durability: 'short_term', domains: [atlas] },
    { id: 'pinned', memory: 'willow', durability: 'session', pinned: true, domains: [beacon] },
    { id: 'legacy', memory: 'cedar' },
  ]
  const domains = [atlas, beacon].map((item, slotIndex) => ({ item, slotIndex }))
  const all = extractKeywordCorpus(selectGraphMemories(memories, false))
  const filtered = extractKeywordCorpus(selectGraphMemories(memories, true))
  assert.equal(all.memoryById.size, 4)
  assert.equal(all.domains.get('atlas').keywords.get('orchard').frequency, 2)
  assert.deepEqual([...filtered.memoryById.keys()], ['kept'])
  assert.equal(filtered.domains.size, 2)
  assert.equal(filtered.domains.get('atlas').keywords.get('orchard').frequency, 1)

  const graph = buildGraphTopology(filtered, domains, null, '')
  assert.equal(graph.sampledMemoryCount, 1)
  assert.equal(graph.edges.filter((edge) => edge.kind === 'shared-keyword').length, 1)
  assert.equal(buildGraphTopology(filtered, domains, 'atlas', 'willow').keywordCount, 0)
  assert.equal(buildGraphTopology(all, domains, 'atlas', 'willow').keywordCount, 1)
})

function makeDreamRun(overrides = {}) {
  return {
    id: 'dream-1',
    status: 'running',
    refinement_run_id: null,
    clusters_reviewed: 0,
    ...overrides,
    summary: {
      queue_planned: false,
      queue_pages: 0,
      single_retry_cluster: null,
      review_wait: null,
      scanning_with_review: false,
      review_interleaved: false,
      total_clusters: 0,
      pause_reason: null,
      ...(overrides.summary ?? {}),
    },
  }
}

function deferred() {
  let resolve
  let reject
  const promise = new Promise((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

test('dreamingStatus distinguishes screening, active review, slice breaks, and stale states', () => {
  const pagedScreening = makeDreamRun({
    refinement_run_id: 'ref-1',
    summary: { queue_pages: 2, total_clusters: 4, scanning_with_review: true },
    clusters_reviewed: 1,
  })
  assert.equal(isDreamScreening(pagedScreening), true)
  assert.equal(isDreamReviewActive(pagedScreening, 'running'), true)
  assert.equal(isDreamReviewActive(pagedScreening, 'paused_saved'), false)

  const waitingReview = makeDreamRun({
    refinement_run_id: 'ref-1',
    summary: { queue_pages: 2, total_clusters: 4, review_wait: { reason: 'backoff' } },
  })
  assert.equal(isDreamReviewActive(waitingReview, 'running'), false)

  const finishedInterleaved = makeDreamRun({
    refinement_run_id: 'ref-1',
    summary: { queue_pages: 2, total_clusters: 2, review_interleaved: true },
    clusters_reviewed: 2,
  })
  assert.equal(isDreamReviewActive(finishedInterleaved, 'running'), false)

  const planned = makeDreamRun({
    refinement_run_id: 'ref-2',
    summary: { queue_planned: true, queue_pages: 0 },
  })
  assert.equal(isDreamScreening(planned), false)
  assert.equal(isDreamReviewActive(planned, 'running'), true)

  const singleRetry = makeDreamRun({
    summary: { single_retry_cluster: 3 },
  })
  assert.equal(isDreamScreening(singleRetry), false)

  const sliceBreak = makeDreamRun({
    status: 'paused_budget',
    summary: { pause_reason: '本段已达到运行时长或调用次数上限，已保存进度' },
  })
  assert.equal(wasSliceBreak(sliceBreak), true)
  assert.equal(dreamDisplayStatus(sliceBreak, null), 'paused_saved')

  const otherBudgetPause = makeDreamRun({
    status: 'paused_budget',
    summary: { pause_reason: 'daily cap reached' },
  })
  assert.equal(wasSliceBreak(otherBudgetPause), false)
  assert.equal(dreamDisplayStatus(otherBudgetPause, null), 'paused_budget')

  // Stale persisted running flags normalize to paused_saved unless active matches.
  const running = makeDreamRun({ id: 'dream-live', status: 'running' })
  assert.equal(dreamDisplayStatus(running, { running: false, active_dream_id: null }), 'paused_saved')
  assert.equal(dreamDisplayStatus(running, { running: true, active_dream_id: 'other' }), 'paused_saved')
  assert.equal(dreamDisplayStatus(running, { running: true, active_dream_id: 'dream-live' }), 'running')

  // Queued daily-paused run unblocks once daily_blocked clears.
  const pausedDaily = makeDreamRun({ id: 'dream-q', status: 'paused_daily' })
  assert.equal(
    dreamDisplayStatus(pausedDaily, { queued_dream_id: 'dream-q', daily_blocked: false }),
    'paused_saved',
  )
  assert.equal(
    dreamDisplayStatus(pausedDaily, { queued_dream_id: 'dream-q', daily_blocked: true }),
    'paused_daily',
  )
  assert.equal(dreamDisplayStatus(makeDreamRun({ status: 'completed' }), null), 'completed')
  assert.equal(dreamDisplayStatus(makeDreamRun({ status: 'paused_user' }), null), 'paused_user')
})

test('annualLetterFormat computes reading stats, parses markdown blocks, and maps poster themes', () => {
  const stats = letterReadingStats('# 写给你的信\n\n你好 world，这是 2026 年的一段真实记录。')
  assert.ok(stats.units > 10)
  assert.equal(stats.minutes, 1)

  assert.equal(formatMonthSpan([1, 4, 12], 'zh-CN'), '1月–12月（覆盖 3 个月）')
  assert.equal(formatMonthSpan([1, 4, 12], 'en'), 'Jan–Dec (3 active months)')
  assert.equal(formatMonthSpan([6], 'zh-CN'), '6月')
  assert.equal(formatMonthSpan([], 'en'), 'No monthly span')

  const blocks = parseLetterBlocks('# 标题\n\n这是一段包含 **加粗** 和 *斜体* 以及 `code` 的文字。\n\n> 一句引用\n\n- 要点一\n1. 序号一\n\n---')
  assert.equal(blocks[0].kind, 'heading')
  assert.equal(blocks[1].kind, 'paragraph')
  assert.ok(blocks[1].spans.some((s) => s.kind === 'bold' && s.text === '加粗'))
  assert.ok(blocks[1].spans.some((s) => s.kind === 'italic' && s.text === '斜体'))
  assert.ok(blocks[1].spans.some((s) => s.kind === 'code' && s.text === 'code'))
  assert.equal(blocks[2].kind, 'blockquote')
  assert.equal(blocks[3].kind, 'listItem')
  assert.equal(blocks[4].kind, 'listItem')
  assert.equal(blocks[5].kind, 'divider')

  assert.equal(selectActiveLetterId([{ id: 'a' }, { id: 'b' }], 'b'), 'b')
  assert.equal(selectActiveLetterId([{ id: 'a' }, { id: 'b' }], 'missing'), 'a')
  assert.equal(selectActiveLetterId([], 'a'), null)

  assert.equal(defaultPosterThemeForAppTheme('hive-light'), 'beeswax')
  assert.equal(defaultPosterThemeForAppTheme('hive-dark'), 'midnight')
  assert.equal(defaultPosterThemeForAppTheme('dark'), 'midnight')
  assert.equal(defaultPosterThemeForAppTheme('light'), 'cream')

  assert.equal(
    shouldShowAnnualInvite({
      onboardingOpen: false,
      year: 2026,
      hasMemories: true,
      letterCount: 0,
      alreadyInvited: false,
      generating: false,
    }),
    true,
  )
  assert.equal(
    shouldShowAnnualInvite({
      onboardingOpen: true,
      year: 2026,
      hasMemories: true,
      letterCount: 0,
      alreadyInvited: false,
      generating: false,
    }),
    false,
  )
  assert.equal(
    shouldShowAnnualInvite({
      onboardingOpen: false,
      year: 2026,
      hasMemories: false,
      letterCount: 0,
      alreadyInvited: false,
      generating: false,
    }),
    false,
  )
  assert.equal(
    shouldShowAnnualInvite({
      onboardingOpen: false,
      year: 2026,
      hasMemories: true,
      letterCount: 1,
      alreadyInvited: false,
      generating: false,
    }),
    false,
  )
  assert.equal(
    shouldShowAnnualInvite({
      onboardingOpen: false,
      year: 2026,
      hasMemories: true,
      letterCount: 0,
      alreadyInvited: true,
      generating: false,
    }),
    false,
  )
  assert.equal(
    shouldShowAnnualInvite({
      onboardingOpen: false,
      year: 2026,
      hasMemories: true,
      letterCount: 0,
      alreadyInvited: false,
      generating: true,
    }),
    false,
  )

  assert.equal(stripLeadingH1('# 写给 2026\n\n你好呀'), '你好呀')
  assert.equal(stripLeadingH1('没有标题\n\n正文'), '没有标题\n\n正文')
  assert.equal(formatWarmDate('2026-12-23T17:02:17Z', 'zh-CN'), '2026 年 12 月 23 日')
  assert.equal(formatWarmDate('2026-12-23T17:02:17Z', 'en'), 'Dec 23, 2026')
  assert.equal(letterNonPunctuationCount('# 写给 2026 的你！\n\n> 这是一句，温暖的话。\n\n你走过了很长的一段路——真的。', 'zh-CN'), 25)
  assert.equal(letterNonPunctuationCount("# A Letter for 2026!\n\n> You didn't stop.", 'en'), 7)

  assert.equal(
    resolveAnnualLetterReadiness({ hasMemories: true, hasProvider: true, connectedAgentCount: 1, sessionCount: 5, pendingSessionCount: 0 }),
    'ready',
  )
  assert.equal(
    resolveAnnualLetterReadiness({ hasMemories: true, hasProvider: false, connectedAgentCount: 1, sessionCount: 5, pendingSessionCount: 0 }),
    'need_model',
  )
  assert.equal(
    resolveAnnualLetterReadiness({ hasMemories: false, hasProvider: false, connectedAgentCount: 0, sessionCount: 0, pendingSessionCount: 0 }),
    'need_agent',
  )
  assert.equal(
    resolveAnnualLetterReadiness({ hasMemories: false, hasProvider: true, connectedAgentCount: 0, sessionCount: 3, pendingSessionCount: 2 }),
    'need_agent_and_organize',
  )
  assert.equal(
    resolveAnnualLetterReadiness({ hasMemories: false, hasProvider: true, connectedAgentCount: 2, sessionCount: 4, pendingSessionCount: 3 }),
    'need_organize',
  )
  assert.equal(
    resolveAnnualLetterReadiness({ hasMemories: false, hasProvider: true, connectedAgentCount: 1, sessionCount: 0, pendingSessionCount: 0 }),
    'need_scan',
  )
})

test('virtualListLayout handles empty inputs, multi-column lanes, gaps, and overscan clamping', () => {
  const empty = buildVirtualLayout([], new Map(), 80, 10, 2)
  assert.deepEqual(empty, { rows: [], totalHeight: 0 })
  assert.equal(virtualRowAt([], 0), -1)
  assert.deepEqual(virtualWindow([], 0, 400, 2), [0, 0])

  const keys = ['a', 'b', 'c', 'd', 'e']
  const measured = new Map([
    [JSON.stringify(['a', 'b']), 120],
    [JSON.stringify(['e']), 90],
  ])
  const layout = buildVirtualLayout(keys, measured, 100, 12, 2)
  assert.equal(layout.rows.length, 3)
  assert.deepEqual(
    layout.rows.map((row) => ({ first: row.first, count: row.count, top: row.top, height: row.height })),
    [
      { first: 0, count: 2, top: 0, height: 120 },
      { first: 2, count: 2, top: 132, height: 100 },
      { first: 4, count: 1, top: 244, height: 90 },
    ],
  )
  assert.equal(layout.totalHeight, 334)

  // Binary search includes the inter-row gap with its preceding row.
  assert.equal(virtualRowAt(layout.rows, 0), 0)
  assert.equal(virtualRowAt(layout.rows, 125), 0)
  assert.equal(virtualRowAt(layout.rows, 132), 1)
  assert.equal(virtualRowAt(layout.rows, 243), 1)
  assert.equal(virtualRowAt(layout.rows, 244), 2)
  assert.equal(virtualRowAt(layout.rows, 999), 2)

  // Clamped overscan windows at top, middle, and bottom.
  assert.deepEqual(virtualWindow(layout.rows, 0, 100, 1), [0, 2])
  assert.deepEqual(virtualWindow(layout.rows, 135, 50, 0), [1, 2])
  assert.deepEqual(virtualWindow(layout.rows, 200, 500, 3), [0, 3])
})

test('createBrowseSection coalesces invalidations, ignores stale completions, and tracks errors', async () => {
  const first = deferred()
  const second = deferred()
  let calls = 0
  const section = createBrowseSection(0, () => {
    calls += 1
    if (calls === 1) return first.promise
    if (calls === 2) return second.promise
    return Promise.reject(new Error('boom'))
  })

  const deactivate1 = section.activate()
  section.resume()
  assert.equal(section.getSnapshot().status, 'loading')
  // Invalidate while the first read is still in flight: coalesces into a second read.
  section.invalidate()
  first.resolve(1)
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(section.getSnapshot().status, 'loading')
  assert.equal(section.getSnapshot().value, 0)

  second.resolve(2)
  await new Promise((resolve) => setTimeout(resolve, 0))
  assert.equal(calls, 2)
  assert.deepEqual(section.getSnapshot(), { value: 2, status: 'ready' })

  // Deactivating mid-flight prevents stale completions from overwriting state.
  section.invalidate()
  deactivate1()
  await new Promise((resolve) => setTimeout(resolve, 0))
  assert.equal(section.getSnapshot().value, 2)
  assert.equal(section.getSnapshot().status, 'idle')

  // Retry after error path.
  const deactivate2 = section.activate()
  section.resume()
  await new Promise((resolve) => setTimeout(resolve, 0))
  assert.equal(section.getSnapshot().status, 'error')
  deactivate2()
})

test('createMemoryBrowseInventory paginates, restarts on inventory change, and re-batches ranks', async () => {
  const pageCalls = []
  const rankCalls = []
  let inventoryChangedCount = 0

  let step = 0
  const inventory = createMemoryBrowseInventory({
    fetchPage: async (cursor, limit) => {
      pageCalls.push({ cursor, limit })
      step += 1
      if (step === 1) {
        return {
          items: [{ id: 'm1' }, { id: 'm2' }],
          links: { m1: ['l1'] },
          next_cursor: { rev: 1, offset: 2 },
        }
      }
      if (step === 2) {
        throw new Error('MEMORY_INVENTORY_CHANGED: rev updated')
      }
      if (step === 3) {
        return {
          items: [{ id: 'm3' }, { id: 'm4' }],
          links: { m3: ['l3'] },
          next_cursor: { rev: 2, offset: 2 },
        }
      }
      return {
        items: [{ id: 'm4' }, { id: 'm5' }],
        links: {},
        next_cursor: null,
      }
    },
    fetchImportance: async (ids) => {
      rankCalls.push([...ids])
      return ids.map((id, idx) => ({ memory_id: id, score: idx + 1 }))
    },
    onInventoryChanged: () => {
      inventoryChangedCount += 1
    },
  })

  const deactivate = inventory.activate()
  inventory.resume()
  await new Promise((resolve) => setTimeout(resolve, 10))
  assert.equal(inventory.getSnapshot().inventoryStatus, 'ready')
  assert.equal(inventory.getSnapshot().hasMore, true)
  assert.deepEqual(inventory.getSnapshot().pages[0].items.map((item) => item.id), ['m1', 'm2'])
  assert.deepEqual(rankCalls[0], ['m1', 'm2'])

  // loadMore triggers MEMORY_INVENTORY_CHANGED -> restarts transparently from cursor null.
  inventory.loadMore()
  await new Promise((resolve) => setTimeout(resolve, 10))
  assert.equal(inventoryChangedCount, 1)
  assert.deepEqual(pageCalls.map((call) => call.cursor), [
    null,
    { rev: 1, offset: 2 },
    null,
  ])
  assert.deepEqual(inventory.getSnapshot().pages.flatMap((page) => page.items.map((i) => i.id)), ['m3', 'm4'])
  assert.equal(inventory.getSnapshot().hasMore, true)

  // Next loadMore deduplicates m4 and closes pagination.
  inventory.loadMore()
  await new Promise((resolve) => setTimeout(resolve, 10))
  assert.deepEqual(inventory.getSnapshot().pages.flatMap((page) => page.items.map((i) => i.id)), ['m3', 'm4', 'm5'])
  assert.equal(inventory.getSnapshot().hasMore, false)

  // setImportanceRevision re-batches all seen IDs without re-fetching pages.
  const pageCountBefore = pageCalls.length
  const rankCountBefore = rankCalls.length
  inventory.setImportanceRevision(2)
  await new Promise((resolve) => setTimeout(resolve, 10))
  assert.equal(pageCalls.length, pageCountBefore)
  assert.equal(rankCalls.length, rankCountBefore + 1)
  assert.deepEqual(rankCalls.at(-1), ['m3', 'm4', 'm5'])
  deactivate()
})
