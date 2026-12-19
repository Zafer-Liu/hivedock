import { useId, type ReactNode } from 'react'
import { Moon } from 'lucide-react'
import '../styles/dreaming.css'

// Pause CSS loops when a mounted scene or home row scrolls out of view.
// React 19 runs this ref cleanup on removal or when the run ends.
function observeActivity(node: HTMLElement | null) {
  if (!node || typeof IntersectionObserver === 'undefined') return
  const observer = new IntersectionObserver(([entry]) => {
    node.toggleAttribute('data-offscreen', !entry.isIntersecting)
  })
  observer.observe(node)
  return () => {
    observer.disconnect()
    node.removeAttribute('data-offscreen')
  }
}

export function DreamingActivity() {
  return <span ref={observeActivity} className="dream-activity" aria-hidden="true"><i /><i /><i /></span>
}

// Trails show screening or a completed group. The separate moon orbit is
// indeterminate and must not restart when the checkpoint changes.
const trails = [
  'M42 87 C163 4 223 167 383 112',
  'M70 166 C177 171 281 19 388 83',
  'M624 40 C558 12 558 145 470 106',
]
const stars = [
  [111, 68, 1.5], [150, 111, 2], [181, 50, 1.6], [210, 72, 1.2], [234, 126, 2.2],
  [257, 90, 1.4], [277, 39, 1.3], [301, 134, 1.6], [321, 67, 2.4], [342, 103, 1.6],
  [366, 49, 1.6], [399, 22, 1.2], [462, 39, 1.5], [494, 76, 1.8], [506, 116, 1.2],
  [521, 39, 1.8], [565, 91, 2.2], [584, 53, 1.4], [617, 108, 1.4], [608, 29, 2],
] as const

function sceneState(status?: string) {
  if (status === 'running' || status === 'failed') return status
  if (status === 'completed') return 'complete'
  if (status?.startsWith('paused_') || status === 'retry_wait' || status === 'yielded_busy') return 'paused'
  return 'idle'
}

export function DreamingScene({ children, status, checkpoint = 0, compact = false, screening, reviewActive = false }: {
  children: ReactNode
  status?: string
  checkpoint?: number
  compact?: boolean
  screening?: 'live' | 'waiting'
  reviewActive?: boolean
}) {
  const id = useId()
  const state = sceneState(status)
  const orbit = state === 'running' && reviewActive
  const paint = (name: string) => `url(#${id}-${name})`
  return <div ref={state === 'running' ? observeActivity : undefined} className="dream-scene"
    data-state={state} data-compact={compact} data-screening={screening} data-reviewing={orbit}>
    <svg className="dream-scene-art" aria-hidden="true" focusable="false" viewBox="0 0 640 232" preserveAspectRatio="xMidYMid slice">
      <defs>
        <linearGradient id={`${id}-sky`} x2="0" y2="1">
          <stop stopColor="var(--dream-zenith)" />
          <stop offset=".68" stopColor="var(--dream-horizon)" />
          <stop offset="1" stopColor="var(--dream-mist)" />
        </linearGradient>
        <radialGradient id={`${id}-halo`}>
          <stop stopColor="var(--dream-light)" stopOpacity=".82" />
          <stop offset=".5" stopColor="var(--dream-light)" stopOpacity=".24" />
          <stop offset="1" stopColor="var(--dream-light)" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={`${id}-comet`} x2="0" y2="1">
          <stop stopColor="var(--dream-star)" stopOpacity="0" />
          <stop offset="1" stopColor="var(--dream-star)" />
        </linearGradient>
        <linearGradient id={`${id}-moon`} x1=".2" y1="0" x2=".8" y2="1">
          <stop stopColor="#fff" />
          <stop offset="1" stopColor="var(--dream-light)" />
        </linearGradient>
        <path id={`${id}-spark`} d="M0 -9 Q1 -1 7 0 Q1 1 0 9 Q-1 1 -7 0 Q-1 -1 0 -9Z" />
      </defs>
      <path fill={paint('sky')} d="M0 0H640V232H0Z" />
      <circle cx="425" cy="99" r="137" fill={paint('halo')} />
      <g fill="var(--dream-star)">
        {stars.map(([x, y, radius]) => <circle key={x} cx={x} cy={y} r={radius} />)}
        <use href={`#${id}-spark`} x="277" y="65" />
        <use href={`#${id}-spark`} x="548" y="62" />
        <use href={`#${id}-spark`} x="356" y="131" />
      </g>
      <g fill="none" stroke="var(--dream-star)" strokeWidth="1" opacity=".4">
        <path d="M181 50 210 72 257 90 277 65 321 67 366 49 M494 76 521 39 548 62 565 91 617 108" />
        {trails.map((d) => <path key={d} d={d} />)}
      </g>
      {state === 'running' && screening !== 'waiting' && <g key={screening ?? checkpoint} fill="none" strokeLinecap="round" stroke="var(--dream-star)">
        {trails.map((d) => <g key={d} className="dream-trail">
          <path className="dream-sweep dream-tail" d={d} pathLength={100} strokeWidth="1.5" strokeOpacity=".56" />
          <path className="dream-sweep" d={d} pathLength={100} strokeWidth="4" />
        </g>)}
      </g>}
      {orbit && <g className="dream-orbit" transform="translate(425 99) rotate(-16) scale(1 .78)">
        <circle r="70" fill="none" stroke="var(--dream-star)" strokeOpacity=".38" />
        <g className="dream-comet">
          <path d="M42 -56 A70 70 0 0 1 70 0" fill="none" stroke={paint('comet')} strokeWidth="3" />
          <circle cx="70" r="9" fill="var(--dream-light)" opacity=".4" />
          <circle cx="70" r="4.5" fill="var(--dream-star)" stroke="var(--dream-zenith)" strokeOpacity=".55" />
        </g>
      </g>}
      <g className="dream-moon">
        <circle cx="425" cy="99" r="48" fill="var(--dream-horizon)" opacity=".34" />
        <path d="M432 51A48 48 0 1 0 473 111A42 42 0 0 1 432 51Z" fill={paint('moon')} />
        <path d="M395 61A48 48 0 0 0 462 130" fill="none" stroke="white" strokeWidth="1.2" opacity=".8" />
        <g className="dream-flare" fill="var(--dream-star)">
          <use href={`#${id}-spark`} transform="translate(448 82) scale(1.5)" />
          <use href={`#${id}-spark`} transform="translate(464 65) scale(.6)" />
        </g>
      </g>
      <path fill="var(--dream-far)" opacity=".65" d="M0 167Q85 113 174 144T320 146Q363 128 403 149T499 145Q557 113 640 130V232H0Z" />
      <path fill="var(--dream-mist)" d="M0 181Q133 117 250 170C323 207 359 149 441 164S539 120 640 158V232H0Z" />
      <path fill="var(--dream-far)" d="M0 170C94 127 139 215 254 174S361 186 421 183C531 177 526 125 640 154V232H0Z" />
      <path fill="var(--dream-near)" d="M0 181C135 145 194 213 286 191S415 221 506 181Q591 149 640 164V232H0Z" />
      <path fill="none" stroke="var(--dream-light)" opacity=".5" d="M201 199C310 166 375 224 479 190S595 153 640 166" />
    </svg>
    <div className="dream-scene-content">{children}</div>
  </div>
}

export function DreamingEmpty({ children }: { children: ReactNode }) {
  return <DreamingScene compact>
    <div className="flex items-center gap-3">
      <span className="grid size-9 shrink-0 place-items-center rounded-lg bg-[var(--app-accent-soft)] text-[var(--app-accent)]" aria-hidden="true">
        <Moon size={18} />
      </span>
      <p role="status" className="text-sm font-medium text-[var(--app-secondary)]">{children}</p>
    </div>
  </DreamingScene>
}
