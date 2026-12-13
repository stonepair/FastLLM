/**
 * Where "up" leads from a page under a list: the list as it was last
 * left, filters and all (they live in its URL), so going back from a
 * upstream's editor finds the same filtered list. Falls back to the bare
 * list when it was never opened in this tab.
 */

type View = { to: string; search: Record<string, unknown> }

const last = new Map<string, Record<string, unknown>>()

/** Notes `search` as the last view of the list at `path`. */
export function rememberList(path: string, search: Record<string, unknown>) {
  last.set(path, search)
}

/** The last view of the list at `path`: pass to a `Link` or `navigate`. */
export function listView(path: string): View {
  return { to: path, search: last.get(path) ?? {} }
}
