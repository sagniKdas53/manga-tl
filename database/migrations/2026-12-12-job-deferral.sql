-- Refusal plan §5 and §7: a parked provider defers a job instead of spending its attempts, and a
-- run that ends with explained manual work finishes as NEEDS_REVIEW. init.sql has the column; a
-- database that keeps its data takes this file. Additive and safe to re-run.
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-12-job-deferral.sql

BEGIN;

ALTER TABLE public.jobs
    ADD COLUMN IF NOT EXISTS not_before timestamp(6) with time zone;

COMMIT;
