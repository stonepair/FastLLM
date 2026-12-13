# fastllm web UI

Admin console for the gateway. Built as a static single-page app and
embedded into the `fastllm` binary by `crates/server/build.rs`; the gateway
serves it at `/`, and it talks to the admin API under `/api/admin`.

Stack: Vite, React, TypeScript, Tailwind CSS 4, shadcn/ui (Radix),
TanStack Query (server state), TanStack Router, TanStack Table v9 (data
tables, see `src/components/data-table.tsx`), React Hook Form with Zod
(forms and validation), and i18next (translations).

## Layout

- `src/app/`: the console shell. `nav.ts` lists the pages the sidebar
  shows; `app-layout.tsx` is the signed-in layout (sidebar, header with
  the page name, language and theme menus); `session.ts` signs in and out.
- `src/router.tsx`: routes. Console pages sit under one layout route
  whose `beforeLoad` checks the session and sends a signed-out visitor to
  `/login?redirect=...`; a 401 from any later query does the same (see
  `src/lib/query-client.ts`). Pages not built yet are placeholders, one
  per sidebar entry.
- `src/routes/`: pages, a folder per area (`upstreams/`, `api-keys/`, ...).
  A route's own component is named for what it shows: `*-page.tsx` for a
  list or a page of its own, `*-detail.tsx` and `*-editor.tsx` for one
  item's page and its form. Pieces only that area uses (dialogs, rows,
  cells, filters) sit beside them, one per file. A form's rules (its zod
  schema, starting values and what it sends) live in `*-form.ts`, apart
  from the component, so they can be tested without React.
- `src/components/`: what more than one area uses, such as badges, the
  request log row, the audit timeline and the blocks of a detail page
  (`detail-page.tsx`). `components/ui/` is shadcn's, edited only through
  its CLI. `src/hooks/` holds `use-*` hooks; `src/lib/` holds plain
  functions and data (formatting, money, vendors, roles, the quota rules
  every quota form shares).
- File names are kebab-case. Imports within a folder are relative
  (`./x`); anything else goes through `@/`, so no import climbs out with
  `../`.
- Unit tests (Vitest) sit beside the code they test as `*.test.ts` and
  run in UTC; `src/test/fixtures.ts` builds sample API objects. Run them
  with `pnpm test` (or `make web-test`; `make check` runs them too).

## Look

Colours come from the logo, set in `src/index.css`:

- **Ramps.** Four ramps, each stepped by OKLCH lightness (50 lightest …
  950 darkest) so a step means the same thing in every hue: brand blue
  (`#245BFF` is step 600), brand green (`#34C759` is step 400), a pure
  neutral gray, and amber and red added for warning and error on the
  same steps.
- **Roles.** Components use roles, never ramp steps or Tailwind's own
  palette: `primary` (near-black, near-white in dark mode: buttons,
  switches, the active page), `success` (brand green), `warning`,
  `destructive`, `info` (brand blue), and the neutrals (`background`, `card`, `muted`, `border`, ...). Dark mode
  takes lighter steps of the same ramps, not an inversion. Every text
  pairing clears WCAG AA (4.5:1) in both themes.
- **Badges.** A tinted badge uses one `tone-*` class (`tone-success`,
  `tone-warning`, `tone-danger`, `tone-info`, `tone-neutral`, or
  `tone-c1` … `tone-c8` for identity such as group tags), plus
  `ring-1 ring-inset`. Its text and wash are checked together; do not
  build washes by hand (`bg-success/10 text-success` falls below 4.5:1).
- **Charts.** Eight hues in a fixed order, brand blue and green first:
  `--chart-1` … `--chart-8`, with `--chart-other` for the remainder.
  Assign in order and never cycle. The order passes colour-blind
  separation checks (protan/deutan simulation, adjacent pairs ΔE ≥ 16
  in OKLab ×100 in both themes; the first three also as any pair), and
  every hue holds 3:1 against the card.
- **Depth.** None on the page: borders separate regions. Only floating
  layers (menus, dialogs, toasts) cast a shadow.
- **Shape.** One 6px radius for controls, tables and panels.
- **Type.** Geist for Latin text and figures (tabular in tables and
  stats), the system's Chinese face for CJK, Geist Mono for keys, ids
  and code.
- **Layout.** A sidebar, then content up to 1280px wide, left-aligned.
  A page opens with `<PageHeader>` (title, one line on what it is for,
  actions on the right); list pages are tables, not grids of cards.
- **Logo.** The mark (an L with three bars) beside "FastLLM", from
  `src/assets/brand/` (`fastllm-logo.svg` the full logo,
  `fastllm-mark.svg` the mark alone, `fastllm-mark-mono.svg` the mark
  in black and white; `public/favicon.svg` is the black and white mark on
  a square canvas with a margin, so its outline is not clipped at 16px).
  `<Wordmark>` draws it inline: "Fast" takes the text colour, so it reads
  in both themes, while the mark and "LLM" keep the brand's green and
  blue. The collapsed sidebar shows the mark alone.

## Vendor logos

`src/lib/vendors.ts` lists the upstream vendors the console recognises,
each with its API domains and logo; `<VendorIcon>` draws an upstream's.
An upstream's vendor is the one its `provider` names, else the one whose
domain its base URL is on (the most specific domain wins, so
`openai.azure.com` is Azure); an unknown host shows the upstream's
initial. Logos come from LobeHub's icons (`@lobehub/icons-static-svg`,
MIT) and are bundled, so drawing one never contacts a third party.

## Translations

Strings live in `src/i18n/locales/`. `zh-CN.ts` is the source of truth
and the fallback; every other locale must have the same keys, which the
type checker enforces, and `t("...")` only accepts keys that exist. The
browser language picks the first locale (any `zh-*` gives Chinese, any
`en-*` English, anything else Chinese) and the language menu overrides it,
remembered in localStorage.

Admin API errors with a fixed meaning are translated by their code
(`src/i18n/errors.ts`); the others carry a specific server message, shown
as is.

## Development

```sh
# Terminal 1: the gateway
cargo run -- serve

# Terminal 2: the UI with hot reload, proxying /api to the gateway
cd web && pnpm install && pnpm dev
```

Set `FASTLLM_GATEWAY` to proxy to a gateway other than `http://127.0.0.1:8080`.

## Release build

```sh
cd web && pnpm build   # writes web/dist
cargo build --release  # embeds web/dist
```

Without `web/dist`, the binary embeds a page explaining how to build the UI.

## Auth

Signing in posts a username and password to `/api/admin/session`. The server
answers with two `HttpOnly` cookies: a 15-minute access token sent with
every admin request, and a refresh token scoped to `/api/admin/session`.
The UI never sees either. `src/api/client.ts` handles expiry: on 401
`unauthorized` it calls `/api/admin/session/refresh` once (shared by
concurrent requests) and retries. If another tab refreshed first, the
server answers 409 `refresh_conflict` and the client just retries, since
the browser already holds the new cookies. On 401 `session_expired` the
user has to sign in again.

Pages are served with a strict `Content-Security-Policy`
(`script-src 'self'`), so don't add inline scripts or load code from
other origins.

## Layout

- `src/api/`: the admin API. `client.ts` sends requests (`api(path,
{ method, body, query, signal })`); `keys.ts` holds every cache key.
  Each resource has a module (`upstreams.ts`, `api-keys.ts`, `accounts.ts`,
  `logs.ts`, ...) with its queries and the requests that change it.
  A change refreshes the queries it affects before it resolves, so pages
  call it from `useMutation` and never invalidate the cache themselves.
- `src/api/types.ts` is generated from the Rust structs in
  `crates/server/src/admin` with `ts-rs`. Don't edit it by hand. After
  changing those structs, run `cargo xtask gen-ts` (needs `pnpm install`
  here first, since the output goes through Prettier). In CI,
  `cargo xtask gen-ts --check` fails when the file is out of date.
- `src/routes/`: pages. `src/router.tsx` registers them.
- `src/components/ui/`: shadcn components. Add more with
  `pnpm dlx shadcn@latest add <name>`.
