-- Refusal plan section 4: a series and a chapter can each name their own ordered "models to try
-- when a model refuses". Resolution is chapter, then series, then System Settings for the
-- chapter's translation provider. NULL inherits; [] means none at that level. init.sql has the
-- columns; a database that keeps its data takes this file. Additive and safe to re-run.
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-13-refusal-list-overrides.sql

ALTER TABLE public.series ADD COLUMN IF NOT EXISTS tl_refusal_fallback_models jsonb;
ALTER TABLE public.chapters ADD COLUMN IF NOT EXISTS tl_refusal_fallback_models jsonb;
