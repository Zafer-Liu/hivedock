import { useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'

interface CardColumnsProps<T> {
  items: readonly T[]
  getKey: (item: T) => string
  renderItem: (item: T) => ReactNode
  /** 单列最小宽度；列数由容器宽度决定。 */
  minWidth?: number
  maxColumns?: number
  gap?: number
  /** 估算卡片高度，用于把卡片分到当前最短的列，减少列尾参差。 */
  estimate?: (item: T) => number
}

/**
 * 紧密分列的卡片流：卡片按顺序放进当前最短的列，列内各自纵向堆叠、互不撑高。
 * 按行填充的网格会在矮卡片下方留出空洞，这里和参考站的动态流一样按列排布。
 */
export function CardColumns<T>({ items, getKey, renderItem, minWidth = 300, maxColumns = 4, gap = 16, estimate }: CardColumnsProps<T>) {
  const container = useRef<HTMLDivElement>(null)
  const [width, setWidth] = useState(0)

  useLayoutEffect(() => {
    const node = container.current
    if (!node) return
    const measure = () => setWidth(node.getBoundingClientRect().width)
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(node)
    return () => observer.disconnect()
  }, [])

  const columns = Math.max(1, Math.min(maxColumns, Math.floor((width + gap) / (minWidth + gap))))

  const buckets = useMemo(() => {
    const next: T[][] = Array.from({ length: columns }, (): T[] => [])
    const heights = new Array<number>(columns).fill(0)
    items.forEach((item) => {
      let target = 0
      for (let index = 1; index < columns; index += 1) {
        if (heights[index] < heights[target]) target = index
      }
      next[target].push(item)
      heights[target] += estimate ? estimate(item) : 1
    })
    return next
  }, [items, columns, estimate])

  return (
    <div
      ref={container}
      className="grid items-start"
      style={{ gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))`, gap }}
    >
      {buckets.map((bucket, index) => (
        <div key={index} className="flex min-w-0 flex-col" style={{ gap }}>
          {bucket.map((item) => <div key={getKey(item)}>{renderItem(item)}</div>)}
        </div>
      ))}
    </div>
  )
}
