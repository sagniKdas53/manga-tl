-- Model sync (#440): models a setting names that the provider's live catalog no longer lists.
-- The backend fills it after each catalog refresh; once a model has been missing for
-- MODEL_RETIRE_AFTER_HOURS (48 h) it is retired: its fallback takes its place where there is one.
-- init.sql has the table; a database that keeps its data takes this file. Safe to re-run.
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-17-model-tombstones.sql

CREATE TABLE IF NOT EXISTS public.model_tombstones (
    provider character varying(64) NOT NULL,
    model character varying(255) NOT NULL,
    first_missing_at timestamp(6) with time zone NOT NULL,
    last_missing_at timestamp(6) with time zone NOT NULL,
    retired_at timestamp(6) with time zone,
    CONSTRAINT model_tombstones_pkey PRIMARY KEY (provider, model)
);
