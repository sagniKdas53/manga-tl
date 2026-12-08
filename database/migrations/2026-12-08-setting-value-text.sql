-- #238: a custom model list longer than about three entries did not fit in varchar(255), so the
-- save failed. setting_value becomes text. init.sql has the new type; a database that keeps its
-- data takes this file. Safe to re-run.
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-08-setting-value-text.sql

BEGIN;

ALTER TABLE public.system_settings
    ALTER COLUMN setting_value TYPE text;

COMMIT;
