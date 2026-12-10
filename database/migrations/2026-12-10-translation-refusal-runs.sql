-- A record of every translation run for the refusal-channel A/B: which arm was in force, which
-- model, and what became of each region. init.sql has the table; a database that keeps its data
-- takes this file. Safe to re-run.
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-10-translation-refusal-runs.sql

BEGIN;

CREATE TABLE IF NOT EXISTS public.translation_refusal_runs (
    -- One row per translation run, for the refusal-channel A/B (TL_STRUCTURED_REFUSAL). Keyed by
    -- job id with no foreign key to jobs, so "Clear queue" -- which deletes jobs -- keeps the result.
    job_id text NOT NULL PRIMARY KEY,
    image_id uuid,
    page_id uuid,
    -- The arm in force: off, optional or required.
    channel text NOT NULL,
    tl_provider text,
    tl_model text,
    use_fallback_models boolean,
    -- The form of structured output the pinned model got: loose, strict or json_object.
    response_format text,
    regions integer NOT NULL DEFAULT 0,
    -- Final outcome of every region. Counted as well as refusals, or an arm whose answers could not
    -- be read would look perfect.
    translated integer NOT NULL DEFAULT 0,
    refused integer NOT NULL DEFAULT 0,
    unreadable integer NOT NULL DEFAULT 0,
    unavailable integer NOT NULL DEFAULT 0,
    rejected integer NOT NULL DEFAULT 0,
    -- Every non-OK answer by model, ladder rungs included: [{provider, model, outcome, reason,
    -- stage, count}]. reason "declared_refusal" is the model using the field; the rest are prose.
    refusals jsonb NOT NULL DEFAULT '[]'::jsonb,
    created_at timestamp with time zone NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_translation_refusal_runs_arm
    ON public.translation_refusal_runs USING btree (channel, tl_model);

COMMIT;
