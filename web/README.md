# FastLLM Web Console

The gateway serves this React and TypeScript console at `/`. The console uses
the admin API under `/api/admin`, and the release binary embeds the Vite build.

## Development

Use Node.js 24 and pnpm 10 to match the Docker build. From the repository root,
run these commands in separate terminals:

```sh
make run-api
make web-dev
```

Open the URL printed by Vite. The development server proxies `/api` and
`/health` to `http://127.0.0.1:8080` by default. Set `FASTLLM_GATEWAY` when
running `make web-dev` to use a different gateway.

## Checks and release build

From the repository root:

| Command | Purpose |
| --- | --- |
| `make web-lint` | Lint and type-check the console |
| `make web-test` | Run the colocated Vitest tests |
| `make ts` | Regenerate the admin API types from Rust |
| `make ts-check` | Check that the generated types are up to date |
| `make release` | Build the console and embed it in the release binary |

## Code layout and conventions

- [`src/router.tsx`](src/router.tsx) registers console routes. Keep page-specific
  components and testable form schemas with their pages in [`src/routes/`](src/routes/).
- [`src/api/`](src/api/) contains the admin API client, cache keys, and resource
  modules. Reuse the client for session handling and keep cache invalidation
  with the resource mutations. Regenerate [`types.ts`](src/api/types.ts) after
  changing the Rust API types.
- Shared components live in [`src/components/`](src/components/), including
  shadcn components under [`ui/`](src/components/ui/). Use kebab-case filenames,
  relative imports within a directory, and `@/` for imports across directories.
- Use semantic colors and `tone-*` badge styles from [`src/index.css`](src/index.css).
  Vendor logos and their licenses are listed in the
  [vendor notice](src/assets/vendors/NOTICE.md).
- Keep translation keys in sync across [`src/i18n/locales/`](src/i18n/locales/).
  Chinese (`zh-CN`) is the source locale and fallback.

## Loading and empty lists

Keep the same [ListState](src/components/ui/empty.tsx) mounted from the
first request through an empty response. It reserves space and delays the
spinner by 180 ms. Use the same minimum height for both states.

```tsx
if (query.error) return <QueryError error={query.error} retry={query.refetch} />
if (query.isPending || query.data.length === 0) {
  return (
    <ListState loading={query.isPending}>
      <EmptyHeader>
        <EmptyTitle>{t("common.noData")}</EmptyTitle>
      </EmptyHeader>
    </ListState>
  )
}
```

Keep filters and table headers mounted. For tables with a permanent header,
use one full-width cell for loading and empty messages. Use `isPending` for
initial loading. Background fetches should not hide or dim the entire list.
When retaining results across filter changes, use
[QueryResults](src/components/query-results.tsx) to prevent interaction with
stale rows. Reset retained data when the account or organization changes.

Lint checks common skeleton-to-empty ternaries. For other layouts, try a
delayed empty response, then refresh and change filters. Check that the
background, border and position stay stable at narrow and wide widths.

## Browser layout check

From `web/`, run `pnpm build` and then `node scripts/check-layout.mjs`.
Set `CHROME_BIN` if the Chrome or Chromium executable is not named
`google-chrome`. The script uses a temporary browser profile and simulated
slow API responses on a local preview server. It compares the position,
height and background of overview cards on desktop and narrow screens,
including a date filter change on the console. It needs no running gateway.
