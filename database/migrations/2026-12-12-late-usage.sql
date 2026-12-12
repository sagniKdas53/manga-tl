-- Refusal plan §6: each outbound LLM call carries an immutable call ID, and a call that finishes
-- after its deadline reports its usage late (POST /api/internal/jobs/{id}/late-usage). The on-time
-- breakdown and the late report share one key, the issued job ID and the call ID, so a call is
-- recorded once. origin_job_id keeps the job's ID after "Clear queue" deletes the job (job_id is
-- then set NULL). Rows without a call ID (older workers, local calls) are never deduplicated.
-- init.sql has the columns; a database that keeps its data takes this file. Additive, re-runnable.
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-12-late-usage.sql

BEGIN;

ALTER TABLE public.job_costs
    ADD COLUMN IF NOT EXISTS call_id text,
    ADD COLUMN IF NOT EXISTS origin_job_id text,
    ADD COLUMN IF NOT EXISTS late boolean DEFAULT false NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS uq_job_costs_origin_call
    ON public.job_costs USING btree (origin_job_id, call_id) WHERE call_id IS NOT NULL;

COMMIT;
