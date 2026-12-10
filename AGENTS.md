<!-- gitnexus:start -->
# GitNexus — Code Intelligence

This project is indexed by GitNexus as **manga-tl** (18148 symbols, 35408 relationships, 520 execution flows).

> Index stale? Run `node .gitnexus/run.cjs analyze --index-only` from the project root — it auto-selects an available runner. No `.gitnexus/run.cjs` yet? Bootstrap with `npx`, `bunx`, or `pnpm dlx` — e.g. `bunx gitnexus@latest analyze` (npm 11 npx crash; #1939).

## Always Do

- **MUST run impact before editing.** Use `impact({target: "symbolName", direction: "upstream"})` or `node .gitnexus/run.cjs impact "symbolName" --direction upstream --repo .`; report callers, processes, and risk. Never substitute grep for graph analysis.
- **MUST analyze graph changes before committing.** Use `detect_changes({scope: "all"})` (MCP) or `node .gitnexus/run.cjs detect-changes --scope all --repo .` (CLI fallback). `partial: true` or `truncated: true` is not a clean check — a zero means unseen, not unaffected; re-run it. For regression review: `detect_changes({scope: "compare", base_ref: "main"})` or `node .gitnexus/run.cjs detect-changes --scope compare --base-ref "main" --repo .`.
- MUST warn on HIGH/CRITICAL `risk` pre-edit; never use `riskSharedAxes` to waive a HIGH/CRITICAL `risk` warning. Compare File/symbol: MCP File omits axes; Graph-RAG expands File.
- **MUST treat `risk: UNKNOWN` as unresolved, not as low.** An empty caller set is not evidence the symbol is unused — it can also mean the callers are not resolvable by the index (plain-object property access, dynamic dispatch, cross-language calls). `impact` pairs `UNKNOWN` with a `riskNote` saying so. Confirm with a text search before treating the symbol as safe to change or delete; do not proceed on the strength of a zero.
- **MUST use `query({search_query: "concept"})` for concepts/flows, `context({name: "symbolName"})` for a named symbol, or `impact` for blast radius, on read-only callers, dependencies, imports, or execution flow.** Graph first; text search only for empty/`UNKNOWN`/literals.
- For security review, `explain({target: "fileOrSymbol"})` lists taint findings (source→sink flows; needs `analyze --pdg`).

## Never Do

- NEVER edit a function, class, or method before MCP/CLI impact analysis.
- NEVER ignore HIGH or CRITICAL risk warnings from impact analysis, and never read `UNKNOWN` as an all-clear — it means the walk could not answer, which is the one verdict that requires confirming by other means.
- NEVER rename symbols with find-and-replace — use `rename` which understands the call graph.
- NEVER commit before MCP/CLI graph change analysis.

## Resources

| Resource | Use for |
| --- | --- |
| `gitnexus://repo/manga-tl/context` | Codebase overview, check index freshness |
| `gitnexus://repo/manga-tl/clusters` | All functional areas |
| `gitnexus://repo/manga-tl/processes` | All execution flows |
| `gitnexus://repo/manga-tl/process/{name}` | Step-by-step execution trace |

## CLI

| Task | Read this skill file |
| --- | --- |
| Understand architecture / "How does X work?" | `.claude/skills/gitnexus-exploring/SKILL.md` |
| Blast radius / "What breaks if I change X?" | `.claude/skills/gitnexus-impact-analysis/SKILL.md` |
| Trace bugs / "Why is X failing?" | `.claude/skills/gitnexus-debugging/SKILL.md` |
| Rename / extract / split / refactor | `.claude/skills/gitnexus-refactoring/SKILL.md` |
| Tools, resources, schema reference | `.claude/skills/gitnexus-guide/SKILL.md` |
| Index, status, clean, wiki CLI commands | `.claude/skills/gitnexus-cli/SKILL.md` |

<!-- gitnexus:end -->

## The worker is a separate index

`worker/` is a git submodule and is indexed as its own repo, **`manga-tl-worker`** (2191 symbols, 4491 relationships, 186 execution flows).

- **`detect_changes()` on `manga-library` cannot see inside `worker/`.** It runs `git diff` in this repo, which sees the submodule as a pointer — it returns `changed_count: 0` for a commit that rewrote worker modules. For worker changes run `detect_changes({repo: "manga-tl-worker"})`.
- Passing `worktree: "<path>/worker"` does **not** work — it is rejected as "not a worktree of repo manga-library".
- `impact()` resolves worker symbols from either index, but only `manga-tl-worker` carries the worker's execution flows.
- Reindex each separately: run `analyze` from the repo root for `manga-library`, from `worker/` for `manga-tl-worker`.

## OpenAPI Schema Synchronization

Whenever you modify the backend API (e.g. creating/updating Controllers, DTOs, or Models), you **MUST** ensure the frontend TypeScript definitions remain in sync.

1. Ensure the backend Docker container is running (`docker compose up backend`).
2. Run `npm run generate-api` from the `frontend` directory.
3. This will pull the live OpenAPI JSON spec from `http://localhost:8080/tlhub/v3/api-docs` and automatically regenerate `frontend/src/api/schema.d.ts`.

## Python Environment & Package Management Standard

The `worker/` service is built on Python. To prevent host environment contamination, dependency conflicts, and disk bloat, all agents and sub-agents **MUST** adhere to the following rules:

### Never Do
- **NEVER** run `pip install` or `python -m pip install` globally, with `sudo`, or with `--user`.
- **NEVER** install packages into system Python (`/usr/lib/python*`) or user directories (`~/.local/lib/python*`).
- **NEVER** invoke `pipx`, `pipenv`, or `virtualenv` — `uv` is the standard across this machine.

### Always Do
- **Dedicated Root Virtual Environment**: All worker development, linting, type-checking, and testing MUST run inside the project root `.venv` (`./.venv`, Python 3.13.12).
- **Dependency Management**:
  - Always update `worker/requirements.txt` (or `pyproject.toml`) first.
  - Install dependencies into the `.venv` using `uv`:
    ```bash
    uv pip install -r worker/requirements.txt --python ./.venv/bin/python
    ```
- **CLI Tools & Linters**:
  - Use `uvx` for ephemeral, sandboxed tool runs (`uvx ruff check worker/`).
  - Or use the binaries installed inside the root venv (`./.venv/bin/ruff`, `./.venv/bin/pytest`).
- **Gates**:
  - From the `worker/` directory:
    ```bash
    cd worker
    ../.venv/bin/python -m ruff check --fix . && ../.venv/bin/python -m ruff format .
    ../.venv/bin/python -m ruff check .
    ../.venv/bin/python -m ruff format --check .
    ../.venv/bin/python -m pyright .
    ../.venv/bin/python -m pytest -q
    ```
