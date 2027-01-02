-- Model sync (#441): a series and a chapter can each name their own ordered fallback lists for
-- OCR, translation, text QA and vision QA, stored together as {"ocr"|"tl"|"qaLlm"|"qaVlm": [...]}.
-- Resolution is chapter, then series, then System Settings for the resolved provider. A stage that
-- is absent inherits; [] means none at that level; NULL inherits every stage. init.sql has the
-- columns; a database that keeps its data takes this file. Additive and safe to re-run.
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-17-fallback-model-overrides.sql

ALTER TABLE public.series ADD COLUMN IF NOT EXISTS fallback_models jsonb;
ALTER TABLE public.chapters ADD COLUMN IF NOT EXISTS fallback_models jsonb;
