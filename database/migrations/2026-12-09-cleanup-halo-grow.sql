-- Cleanup's halo growth (erase the outline or glow round lettering on art) gets a series and a
-- chapter override of System Settings' `cleanupHaloGrow` (NULL = inherit). init.sql has the
-- columns; a database that keeps its data takes this file. Safe to re-run. Nothing is backfilled:
-- a page is cleaned under the new value on its next cleanup (Redo OCR).
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-09-cleanup-halo-grow.sql

BEGIN;

ALTER TABLE public.chapters ADD COLUMN IF NOT EXISTS cleanup_halo_grow boolean;
ALTER TABLE public.series ADD COLUMN IF NOT EXISTS cleanup_halo_grow boolean;

COMMIT;
