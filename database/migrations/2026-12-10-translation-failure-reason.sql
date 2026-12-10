-- Why a region's last translation attempt produced nothing, so the Reader can say the *model*
-- declined rather than leaving the user to suspect the app or the provider. init.sql has the
-- columns; a database that keeps its data takes this file. Safe to re-run.
--
--   docker compose exec -T db psql -U tladmin -d manga_library -v ON_ERROR_STOP=1 \
--     < database/migrations/2026-12-10-translation-failure-reason.sql
--
-- Semantics, deliberately narrow. The worker's refusal module holds that a refusal is a fact
-- about one model's willingness and never a property of the page -- no flag, no blocklist,
-- nothing that outlives the attempt, because another model usually translates the same page
-- without complaint. These two columns are the one exception, and only because a person needs to
-- be told what happened:
--
--   * Nothing may read them to decide routing, to skip a region, or to choose a model.
--   * `translation_failure_reason` describes the last attempt. `translation_refusal_detail` keeps
--     the model's last stated reason: a later attempt that fails without stating one leaves it in
--     place (amended 2026-12-10, so a reason survives the refusal fields being switched off).
--   * Both are cleared the moment an attempt produces text, so a successful redo cannot leave a
--     stale "the model refused" behind it.
--   * `translation_failure_reason` is the machine word: refused, unreadable, unavailable,
--     rejected. `translation_refusal_detail` is the model's own reason when it gave one, capped,
--     and shown as the model's claim rather than as a finding about the artwork.
--
-- Nothing is backfilled: an existing failed region reports no reason until its next attempt.

BEGIN;

ALTER TABLE public.ocr_regions
    ADD COLUMN IF NOT EXISTS translation_failure_reason character varying(32);
ALTER TABLE public.ocr_regions
    ADD COLUMN IF NOT EXISTS translation_refusal_detail character varying(500);

COMMIT;
