# Agent notes

See README.md for layout and commands. Rules that are not obvious from the code:

- Run `just api` after changing any route, request or response type, then commit the regenerated
  `packages/api/src/generated`. Never edit generated files by hand.
- Register routes with `OpenApiRouter::routes(routes!(handler))` and add new feature routers in
  `apps/server/src/app.rs::api_router`. Give every `#[utoipa::path]` an `operation_id` in camelCase: it
  becomes the client function name.
- SQL must run on SQLite and Postgres through sqlx's `Any` driver: bind with `$1, $2, …`, timestamps are
  `BIGINT` epoch milliseconds, ids are UUIDv7 `TEXT`, no `BOOLEAN` columns (store text or integers).
  Every migration needs a twin in `migrations/sqlite` and `migrations/postgres` (`just new-migration`).
  The exception is `migrations/memories`: each agent's own `memories.db`, always SQLite, no twin.
- Errors are `ApiError` → RFC 9457 problem JSON with a stable `code`. The web app reads it with
  `isProblem` / `problemMessage` from `@tuttofare/api`.
- Clippy runs strict (`[workspace.lints]` in `Cargo.toml`: pedantic, nursery, cargo and a curated set of
  restriction lints) with `-D warnings`. Fix the code rather than silence it; when an invariant makes a lint
  wrong, use `#[expect(clippy::…, reason = "…")]` on the narrowest item, never `allow` without a reason.
  Use `foo.rs` + `foo/`, not `foo/mod.rs`.
- There is no `tsc` step: oxlint type-checks `apps/web` and `packages/api` through `tsrs`
  (`options.typeCheck` in each `.oxlintrc.json`), so `bun run lint` reports type errors too. Generated
  files carry `/* oxlint-disable */` (set in `packages/api/scripts/generate.ts`): rules skip them,
  types don't. Parse rather than cast with `as`: use the zod (mini) schemas generated into
  `@tuttofare/api/zod` for server data and enums, local `zod/mini` schemas for other shapes. React
  Doctor (`bun run doctor`) must stay clean.
- Commit messages follow Conventional Commits (checked by `cog verify`).
- `just check` must pass before you call work done.

## How To PR

- Title a PR as a plain-English sentence a person would read in a list, saying what it delivers: "Landing
  page and documentation site", "Sign in to boat.dev". Commits carry the Conventional Commits prefix; the
  title does not. Replace GitHub's default title (the branch name or the first commit), which messes with
  the changelog.
- when working on a feature, do not add `fix` commits for that same feature; prefer using --fixup and autosquash.
