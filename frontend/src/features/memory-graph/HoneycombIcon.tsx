import type { SVGProps } from 'react'

interface HoneycombIconProps extends SVGProps<SVGSVGElement> {
  size?: number
}

/** Crisp 3-cell interlocking honeycomb glyph matching Lucide stroke weight. */
export function HoneycombIcon({ size = 16, className, ...props }: HoneycombIconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.85}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={className}
      {...props}
    >
      <path d="M8 3.95 12 6.25v4.6L8 13.15l-4-2.3v-4.6Z" />
      <path d="M16 3.95 20 6.25v4.6l-4 2.3-4-2.3v-4.6Z" />
      <path d="M12 10.85 16 13.15v4.6l-4 2.3-4-2.3v-4.6Z" />
    </svg>
  )
}

interface HexSwatchProps {
  fill: string
  stroke?: string
  innerFill?: string
  size?: number
  className?: string
}

/** Flat-top hexagon swatch for legends, filter chips, and inspector headers. */
export function HexSwatch({ fill, stroke, innerFill, size = 12, className }: HexSwatchProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      aria-hidden="true"
      className={className}
    >
      <polygon
        points="15,8 11.5,14.06 4.5,14.06 1,8 4.5,1.94 11.5,1.94"
        fill={fill}
        stroke={stroke ?? 'none'}
        strokeWidth={stroke ? 1.4 : 0}
        strokeLinejoin="round"
      />
      {innerFill && (
        <polygon
          points="11.6,8 9.8,11.12 6.2,11.12 4.4,8 6.2,4.88 9.8,4.88"
          fill={innerFill}
        />
      )}
    </svg>
  )
}
