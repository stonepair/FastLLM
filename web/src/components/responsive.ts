/**
 * Responsive table columns, shared by the list pages.
 *
 * A list keeps its identifying column and its actions at every width;
 * other columns appear as the content area widens (`showFrom`). What a
 * hidden column says is either repeated under the name in the first
 * column (`onlyBelow`) or one click away in the row's own page. Below
 * that, the table scrolls inside its frame, never the whole page, and
 * the actions column stays pinned to the right edge (`stickyEnd`).
 *
 * Widths are the content area's, not the window's: the layout is a
 * `@container`, so a collapsed sidebar gives columns back.
 */

/**
 * Content widths a column can appear from: sm 32rem, md 42rem, lg 56rem,
 * xl 64rem, 2xl 72rem (Tailwind's `@lg` to `@6xl` container sizes). The
 * content area is the window less the sidebar (16rem) and padding, so a
 * 1440 px window gives about 70rem.
 */
export type Breakpoint = "sm" | "md" | "lg" | "xl" | "2xl"

/** Tailwind needs whole class names in the source to emit them. */
const FROM: Record<Breakpoint, string> = {
  sm: "hidden @lg/main:table-cell",
  md: "hidden @2xl/main:table-cell",
  lg: "hidden @4xl/main:table-cell",
  xl: "hidden @5xl/main:table-cell",
  "2xl": "hidden @6xl/main:table-cell",
}

const BELOW: Record<Breakpoint, string> = {
  sm: "@lg/main:hidden",
  md: "@2xl/main:hidden",
  lg: "@4xl/main:hidden",
  xl: "@5xl/main:hidden",
  "2xl": "@6xl/main:hidden",
}

const INLINE_FROM: Record<Breakpoint, string> = {
  sm: "hidden @lg/main:inline-flex",
  md: "hidden @2xl/main:inline-flex",
  lg: "hidden @4xl/main:inline-flex",
  xl: "hidden @5xl/main:inline-flex",
  "2xl": "hidden @6xl/main:inline-flex",
}

/** A button or badge shown from `bp` up (inline, not a table cell). */
export const inlineFrom = (bp: Breakpoint) => INLINE_FROM[bp]

/** A column (head and cells alike) shown from `bp` up. */
export const showFrom = (bp: Breakpoint) => FROM[bp]

/** Something shown only while the `bp` column is hidden. */
export const onlyBelow = (bp: Breakpoint) => BELOW[bp]

/**
 * The last column, pinned to the right edge while the table scrolls.
 * Opaque, so rows scroll under it, and coloured as its row is: the same
 * hover, open-menu and selected shades (`TableRow`), faded in with the
 * same transition, so the end of the row never changes ahead of the rest.
 */
export const stickyEnd =
  "sticky right-0 bg-card transition-colors group-hover/row:bg-[color-mix(in_oklab,var(--card),var(--muted)_50%)] group-has-aria-expanded/row:bg-[color-mix(in_oklab,var(--card),var(--muted)_50%)] group-data-[state=selected]/row:bg-muted in-data-[slot=table-header]:bg-[color-mix(in_oklab,var(--card),var(--muted)_50%)] shadow-[-8px_0_8px_-8px_rgba(0,0,0,0.08)] dark:shadow-[-8px_0_8px_-8px_rgba(0,0,0,0.5)]"
