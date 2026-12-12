-- Refusal plan §4: the recovery ladder's record on each translation run. init.sql has the
-- columns; a database that keeps its data takes this file. Additive and safe to re-run. Rows
-- written before it keep NULL in the new jsonb columns, which reads as "not instrumented", never
-- as zero recoveries.
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-12-translation-refusal-recovery.sql

BEGIN;

ALTER TABLE public.translation_refusal_runs
    ADD COLUMN IF NOT EXISTS provider_blocked integer NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS refusal_alternates jsonb,
    ADD COLUMN IF NOT EXISTS recovery jsonb;

COMMIT;
