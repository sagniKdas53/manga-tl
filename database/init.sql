--
-- PostgreSQL database dump
--


-- Dumped from database version 15.18
-- Dumped by pg_dump version 15.18

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

--
-- Name: uuid-ossp; Type: EXTENSION; Schema: -; Owner: -
--

CREATE EXTENSION IF NOT EXISTS "uuid-ossp" WITH SCHEMA public;


--
-- Name: EXTENSION "uuid-ossp"; Type: COMMENT; Schema: -; Owner: 
--

COMMENT ON EXTENSION "uuid-ossp" IS 'generate universally unique identifiers (UUIDs)';


SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: chapters; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.chapters (
    id uuid NOT NULL,
    chapter_number double precision NOT NULL,
    cover_image_id uuid,
    created_at timestamp(6) with time zone NOT NULL,
    ocr_model character varying(255),
    ocr_provider character varying(255),
    qa_llm_model character varying(255),
    qa_mode character varying(255),
    qa_provider character varying(255),
    qa_vlm_model character varying(255),
    summary_generated_at timestamp(6) with time zone,
    summary_json jsonb,
    title character varying(255),
    tl_model character varying(255),
    tl_provider character varying(255),
    updated_at timestamp(6) with time zone NOT NULL,
    use_context_memory boolean DEFAULT true NOT NULL,
    use_fallback_models boolean,
    routing_strategy character varying(255),
    cleanup_mode character varying(255),
    ocr_merge_threshold double precision,
    ocr_text_angle boolean,
    cleanup_halo_grow boolean,
    series_id uuid NOT NULL,
    -- NULL inherits the series' list, then System Settings; [] means none for this chapter.
    tl_refusal_fallback_models jsonb,
    -- Model sync (#441): {"ocr"|"tl"|"qaLlm"|"qaVlm": [model, ...]}. A stage absent inherits the
    -- series, then System Settings; [] means none. NULL inherits every stage.
    fallback_models jsonb
);


ALTER TABLE public.chapters OWNER TO tladmin;

--
-- Name: conversation_regions; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.conversation_regions (
    conversation_id uuid NOT NULL,
    region_id uuid NOT NULL,
    "position" integer NOT NULL
);


ALTER TABLE public.conversation_regions OWNER TO tladmin;

--
-- Name: conversations; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.conversations (
    id uuid NOT NULL,
    scene_type character varying(255) NOT NULL,
    page_id uuid NOT NULL
);


ALTER TABLE public.conversations OWNER TO tladmin;

--
-- Name: flyway_schema_history; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.flyway_schema_history (
    installed_rank integer NOT NULL,
    version character varying(50),
    description character varying(200) NOT NULL,
    type character varying(20) NOT NULL,
    script character varying(1000) NOT NULL,
    checksum integer,
    installed_by character varying(100) NOT NULL,
    installed_on timestamp without time zone DEFAULT now() NOT NULL,
    execution_time integer NOT NULL,
    success boolean NOT NULL
);


ALTER TABLE public.flyway_schema_history OWNER TO tladmin;

--
-- Name: images; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.images (
    id uuid NOT NULL,
    created_at timestamp(6) with time zone NOT NULL,
    filename character varying(255) NOT NULL,
    hash character varying(255),
    height integer,
    last_edited_at timestamp(6) with time zone,
    last_rendered_at timestamp(6) with time zone,
    storage_path character varying(255) NOT NULL,
    thumbnail_storage_path character varying(255),
    width integer,
    created_by uuid,
    reader_storage_path character varying(255)
);


ALTER TABLE public.images OWNER TO tladmin;

--
-- Name: job_costs; Type: TABLE; Schema: public; Owner: postgres
--

CREATE TABLE public.job_costs (
    id uuid DEFAULT public.uuid_generate_v4() NOT NULL,
    job_id text,
    image_id uuid NOT NULL,
    provider text,
    model text,
    prompt_tokens integer,
    completion_tokens integer,
    -- Nullable on purpose, and it stays that way: NULL means "no price was available for this
    -- call", which is not the same as $0.00 and must never be rendered as one. Readers report the
    -- unpriced count alongside the total instead of summing NULLs away.
    estimated_cost double precision,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    -- Provenance, all nullable. generation_id is the provider's own id for the call (OpenRouter's
    -- gen-...) and is what makes a row reconcilable against an invoice after the fact.
    generation_id text,
    upstream_provider text,
    cached_tokens integer,
    cost_source text,
    stage text,
    duration_ms integer,
    -- Refusal plan §6: the worker's immutable ID for the call, and the job it was issued for (kept
    -- after the job row is cleared). Unique together, so on-time and late usage record a call once.
    call_id text,
    origin_job_id text,
    -- True for usage reported after the call's deadline (POST /api/internal/jobs/{id}/late-usage).
    late boolean DEFAULT false NOT NULL
);


ALTER TABLE public.job_costs OWNER TO tladmin;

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
    created_at timestamp with time zone NOT NULL DEFAULT now(),
    -- Refusal plan §4. Regions an explicit provider policy block stopped.
    provider_blocked integer NOT NULL DEFAULT 0,
    -- The ordered refusal alternates the run could use (the job's snapshot). NULL: not recorded.
    refusal_alternates jsonb,
    -- What the recovery ladder did: initialDeclines, batchDeclines, batchBlocks, dispatches and
    -- skippedRungs by stage, mutually exclusive recoveries (alternate_context, same_alternate_bare,
    -- original_bare, other_recovery, not_recovered), notRecoveredCauses, per-region attempts.
    -- Ids, models and codes only. NULL for a run recorded before the ladder: unknown, not zero.
    recovery jsonb
);
CREATE INDEX IF NOT EXISTS idx_translation_refusal_runs_arm
    ON public.translation_refusal_runs USING btree (channel, tl_model);
ALTER TABLE public.translation_refusal_runs OWNER TO tladmin;

--
-- Name: jobs; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.jobs (
    id character varying(255) NOT NULL,
    attempt integer,
    callback_applied_at timestamp(6) with time zone,
    created_at timestamp(6) with time zone,
    error text,
    image_id uuid,
    page_id uuid,
    max_attempts integer,
    payload text,
    started_at timestamp(6) with time zone,
    status character varying(255) NOT NULL,
    -- R3 stage-attempt authority. Payload mirrors these fields for worker transport;
    -- the database values, not Redis delivery, decide whether work is current.
    input_generation integer DEFAULT 0 NOT NULL,
    lease_token character varying(255),
    lease_expires_at timestamp(6) with time zone,
    heartbeat_at timestamp(6) with time zone,
    -- Liveness and progress are separate readings on purpose: heartbeat_at only says the worker
    -- process is answering, progress_at/progress_count say the job advanced a unit of work.
    -- A hung inference keeps the first moving and stops the second.
    progress_at timestamp(6) with time zone,
    progress_count integer DEFAULT 0 NOT NULL,
    trace_id character varying(255),
    type character varying(255) NOT NULL,
    updated_at timestamp(6) with time zone,
    -- Refusal plan §5: a deferred PENDING job is not dispatched before this time (every route it
    -- could use was parked). NULL for every other job.
    not_before timestamp(6) with time zone
);


ALTER TABLE public.jobs OWNER TO tladmin;

--
-- Name: layer_edit_history; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.layer_edit_history (
    id uuid NOT NULL,
    edited_at timestamp(6) with time zone NOT NULL,
    new_value_json jsonb,
    previous_value_json jsonb,
    edited_by uuid,
    layer_element_id uuid NOT NULL
);


ALTER TABLE public.layer_edit_history OWNER TO tladmin;

--
-- Name: layer_elements; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.layer_elements (
    id uuid NOT NULL,
    auto_size boolean,
    background_color character varying(255),
    box_shape character varying(255),
    edited_at timestamp(6) with time zone,
    font character varying(255),
    font_style character varying(255),
    font_weight character varying(255),
    is_manually_edited boolean,
    mask_polygon jsonb,
    max_height integer,
    max_width integer,
    overflow boolean,
    rotation double precision,
    size double precision,
    text text,
    text_color character varying(255),
    visible boolean,
    word_wrap boolean,
    x double precision NOT NULL,
    y double precision NOT NULL,
    layer_id uuid NOT NULL,
    region_id uuid,
    -- Tracker R7: an element on an `inpainting` layer is one cleanup patch. `cleanup_ref` names its
    -- content-addressed assets (patch/mask sha256, byte lengths, generator, the worker's original
    -- bounds, and `order`, its paint position within the layer); x/y/max_width/max_height are where
    -- it is drawn now. NULL on text elements. `opacity` NULL means opaque.
    cleanup_ref jsonb,
    opacity double precision CHECK (opacity IS NULL OR (opacity >= 0 AND opacity <= 1)),
    -- #237: TRUE on a patch that was hidden by hiding its region's text, so showing the text brings
    -- it back. A patch hidden on its own keeps FALSE/NULL and stays hidden.
    hidden_with_text boolean
);


ALTER TABLE public.layer_elements OWNER TO tladmin;

--
-- Name: layer_ops; Type: TABLE; Schema: public; Owner: tladmin
--

-- F4 (#178): the page's layer history, for Undo and Redo that survive a reload. One row per layer
-- action, newest last by `seq`, at most 20 per page. `changes` holds the rows the action changed,
-- as [{table, id, before, after}] (to_jsonb rows; null where the row did not exist). See
-- backend-rust/src/layer_ops.rs.
CREATE TABLE public.layer_ops (
    id uuid NOT NULL,
    page_id uuid NOT NULL,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    kind character varying(32) NOT NULL,
    label text NOT NULL,
    batch character varying(64),
    created_by character varying(255),
    created_at timestamp(6) with time zone DEFAULT now() NOT NULL,
    undone boolean DEFAULT false NOT NULL,
    changes jsonb NOT NULL
);


ALTER TABLE public.layer_ops OWNER TO tladmin;

--
-- Name: layers; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.layers (
    id uuid NOT NULL,
    created_at timestamp(6) with time zone NOT NULL,
    metadata_json jsonb,
    target_language character varying(255),
    type character varying(255) NOT NULL,
    visible boolean,
    z_order integer NOT NULL,
    page_id uuid NOT NULL,
    -- F3 (#178): the group (a layer of type `group`, which holds no elements) this layer sits in.
    -- A layer is shown only while it and its group are visible. Groups do not nest.
    parent_id uuid
);


ALTER TABLE public.layers OWNER TO tladmin;

--
-- Name: ocr_regions; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.ocr_regions (
    id uuid NOT NULL,
    approved boolean,
    background_color character varying(255),
    bbox_h integer NOT NULL,
    bbox_w integer NOT NULL,
    bbox_x integer NOT NULL,
    bbox_y integer NOT NULL,
    bubble_h integer,
    bubble_id character varying(255),
    bubble_reading_order integer,
    bubble_w integer,
    bubble_x integer,
    bubble_y integer,
    confidence double precision,
    detected_language character varying(255) NOT NULL,
    detection_confidence double precision,
    mask_polygon jsonb,
    ownership_provenance jsonb,
    ocr_score double precision,
    panel_reading_order integer,
    qa_feedback text,
    qa_score double precision,
    qa_status character varying(255),
    region_type character varying(255),
    rotation double precision,
    safe_text_h integer,
    safe_text_w integer,
    safe_text_x integer,
    safe_text_y integer,
    text text,
    translated_text text,
    translation_failed boolean,
    -- Why the last translation attempt produced nothing, for the Reader to show. Never read to
    -- decide routing, and cleared the moment an attempt produces text. 'refused' means a model
    -- declined; the detail is its last stated reason, kept across later attempts that state none.
    translation_failure_reason character varying(32),
    translation_refusal_detail character varying(500),
    translation_score double precision,
    page_id uuid NOT NULL,
    panel_id uuid,
    -- R3 glyph-mask cleanup: worker-computed, worker-uploaded cleanup assets (CTD glyph mask +
    -- TELEA/AOT reconstruction), referenced by page_scene_builder.rs's build_pipeline_scene
    -- instead of legacy_patch_and_mask's flat fill when present. All nullable and additive:
    -- a NULL cleanup_patch_asset_id falls through to the existing flat-fill/no-plate behaviour.
    cleanup_mask_asset_id character varying(255),
    cleanup_mask_sha256 character(64),
    cleanup_mask_byte_length bigint,
    cleanup_patch_asset_id character varying(255),
    cleanup_patch_sha256 character(64),
    cleanup_patch_byte_length bigint,
    cleanup_bounds jsonb,
    cleanup_generator_sha256 character(64),
    cleanup_diagnostics jsonb,
    text_area_x double precision,
    text_area_y double precision,
    text_area_w double precision,
    text_area_h double precision
);


ALTER TABLE public.ocr_regions OWNER TO tladmin;

--
-- Name: pages; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.pages (
    id uuid NOT NULL,
    page_number integer NOT NULL,
    chapter_id uuid NOT NULL,
    image_id uuid NOT NULL,
    last_edited_at timestamp(6) with time zone,
    last_rendered_at timestamp(6) with time zone,
    scene_revision integer DEFAULT 0 NOT NULL,
    -- Source/geometry generation for OCR/cleanup. This intentionally does not advance for
    -- ordinary scene/layout edits, which only affect scene_revision.
    input_generation integer DEFAULT 0 NOT NULL,
    current_render_job_id character varying(255),
    -- Last edit made by hand in the editor. Sticky: a page someone has worked on is not handed
    -- back to machine QA, which could retranslate it.
    hand_edited_at timestamp(6) with time zone
);


ALTER TABLE public.pages OWNER TO tladmin;

--
-- Name: page_scene_snapshots; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.page_scene_snapshots (
    page_id uuid NOT NULL,
    revision integer NOT NULL CHECK (revision >= 0),
    contract_version character varying(32) NOT NULL CHECK (contract_version = 'page-scene/v1'),
    source_sha256 character(64) NOT NULL CHECK (source_sha256 ~ '^[a-f0-9]{64}$'),
    logical_scene_sha256 character(64) NOT NULL CHECK (logical_scene_sha256 ~ '^[a-f0-9]{64}$'),
    scene_json jsonb NOT NULL,
    created_at timestamp(6) with time zone DEFAULT now() NOT NULL,
    CONSTRAINT page_scene_snapshots_pkey PRIMARY KEY (page_id, revision),
    CONSTRAINT page_scene_snapshots_page_id_logical_scene_sha256_key UNIQUE (page_id, logical_scene_sha256)
);

ALTER TABLE public.page_scene_snapshots OWNER TO tladmin;

CREATE TABLE public.page_scene_owners (
    page_id uuid NOT NULL,
    revision integer NOT NULL,
    owner_id character varying(256) NOT NULL,
    policy_kind character varying(32) NOT NULL,
    policy_action character varying(16) NOT NULL CHECK (policy_action IN ('preserve', 'explain', 'replace', 'review')),
    policy_override character varying(16) CHECK (policy_override IN ('preserve', 'explain', 'replace', 'review')),
    CONSTRAINT page_scene_owners_pkey PRIMARY KEY (page_id, revision, owner_id),
    CONSTRAINT page_scene_owners_snapshot_fkey FOREIGN KEY (page_id, revision) REFERENCES public.page_scene_snapshots(page_id, revision) ON DELETE CASCADE
);

ALTER TABLE public.page_scene_owners OWNER TO tladmin;

CREATE TABLE public.page_scene_assets (
    page_id uuid NOT NULL,
    revision integer NOT NULL,
    asset_id character varying(256) NOT NULL,
    asset_kind character varying(32) NOT NULL,
    asset_sha256 character(64) NOT NULL CHECK (asset_sha256 ~ '^[a-f0-9]{64}$'),
    byte_length bigint NOT NULL CHECK (byte_length >= 0),
    mime_type character varying(128) NOT NULL,
    storage_path text,
    CONSTRAINT page_scene_assets_pkey PRIMARY KEY (page_id, revision, asset_id),
    CONSTRAINT page_scene_assets_snapshot_fkey FOREIGN KEY (page_id, revision) REFERENCES public.page_scene_snapshots(page_id, revision) ON DELETE CASCADE
);

ALTER TABLE public.page_scene_assets OWNER TO tladmin;

CREATE TABLE public.page_render_jobs (
    job_id character varying(255) NOT NULL,
    page_id uuid NOT NULL,
    page_revision integer NOT NULL CHECK (page_revision >= 0),
    logical_scene_sha256 character(64) NOT NULL CHECK (logical_scene_sha256 ~ '^[a-f0-9]{64}$'),
    rendered_png_sha256 character(64) CHECK (rendered_png_sha256 ~ '^[a-f0-9]{64}$'),
    rendered_png_storage_path text,
    renderer_build_sha256 character(64),
    browser_build_sha256 character(64),
    status character varying(16) NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'failed')),
    diagnostics_json jsonb DEFAULT '[]'::jsonb NOT NULL,
    layout_json jsonb DEFAULT '[]'::jsonb NOT NULL,
    created_at timestamp(6) with time zone DEFAULT now() NOT NULL,
    completed_at timestamp(6) with time zone,
    CONSTRAINT page_render_jobs_pkey PRIMARY KEY (job_id),
    -- CASCADE: deleting a page cascades to its snapshots, and its render jobs go with them.
    CONSTRAINT page_render_jobs_snapshot_fkey FOREIGN KEY (page_id, page_revision) REFERENCES public.page_scene_snapshots(page_id, revision) ON DELETE CASCADE
);

ALTER TABLE ONLY public.pages
    ADD CONSTRAINT pages_current_render_job_fkey FOREIGN KEY (current_render_job_id) REFERENCES public.page_render_jobs(job_id) ON DELETE SET NULL;

--
-- Name: panels; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.panels (
    id uuid NOT NULL,
    bbox_h integer NOT NULL,
    bbox_w integer NOT NULL,
    bbox_x integer NOT NULL,
    bbox_y integer NOT NULL,
    grid_col integer,
    grid_row integer,
    reading_order integer NOT NULL,
    image_id uuid NOT NULL
);


ALTER TABLE public.panels OWNER TO tladmin;

--
-- Name: queue_job; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.queue_job (
    id character varying(255) NOT NULL,
    created_at timestamp(6) with time zone,
    image_id uuid,
    payload text,
    region_id uuid,
    status character varying(255),
    type character varying(255),
    updated_at timestamp(6) with time zone
);


ALTER TABLE public.queue_job OWNER TO tladmin;

--
-- Name: search_index; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.search_index (
    id uuid DEFAULT public.uuid_generate_v4() NOT NULL,
    image_id uuid NOT NULL,
    language text NOT NULL,
    content text NOT NULL,
    content_type text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);


ALTER TABLE public.search_index OWNER TO tladmin;

--
-- Name: series; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.series (
    id uuid NOT NULL,
    cover_image_id uuid,
    created_at timestamp(6) with time zone NOT NULL,
    metadata_json jsonb,
    ocr_model character varying(255),
    ocr_provider character varying(255),
    original_language character varying(255) NOT NULL,
    qa_llm_model character varying(255),
    qa_mode character varying(255),
    qa_provider character varying(255),
    qa_vlm_model character varying(255),
    reading_direction character varying(255) NOT NULL,
    source_language character varying(255),
    target_language character varying(255),
    title character varying(255) NOT NULL,
    tl_model character varying(255),
    tl_provider character varying(255),
    updated_at timestamp(6) with time zone NOT NULL,
    routing_strategy character varying(255),
    cleanup_mode character varying(255),
    ocr_merge_threshold double precision,
    ocr_text_angle boolean,
    cleanup_halo_grow boolean,
    use_fallback_models boolean,
    created_by uuid,
    kind character varying(16) DEFAULT 'series'::character varying NOT NULL CONSTRAINT series_kind_check CHECK (kind IN ('series', 'oneshot')),
    -- Refusal plan section 4: the ordered "models to try when a model refuses" for this series'
    -- chapters. NULL inherits System Settings; [] means none for this series.
    tl_refusal_fallback_models jsonb,
    -- Model sync (#441): per-stage fallback lists, as on chapters. NULL inherits every stage.
    fallback_models jsonb
);


ALTER TABLE public.series OWNER TO tladmin;

--
-- Name: system_settings; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.system_settings (
    setting_key character varying(255) NOT NULL,
    setting_value text NOT NULL,
    updated_at timestamp(6) with time zone NOT NULL
);


ALTER TABLE public.system_settings OWNER TO tladmin;

-- Model sync (#440): models a setting names that the provider's live catalog no longer lists.
-- first/last_missing_at are the catalog fetch times that first and last showed it missing;
-- retired_at is set once it has been missing for MODEL_RETIRE_AFTER_HOURS (48 h).
CREATE TABLE public.model_tombstones (
    provider character varying(64) NOT NULL,
    model character varying(255) NOT NULL,
    first_missing_at timestamp(6) with time zone NOT NULL,
    last_missing_at timestamp(6) with time zone NOT NULL,
    retired_at timestamp(6) with time zone,
    CONSTRAINT model_tombstones_pkey PRIMARY KEY (provider, model)
);


ALTER TABLE public.model_tombstones OWNER TO tladmin;

CREATE TABLE public.model_rates (
    model_id character varying(255) NOT NULL,
    provider character varying(255),
    prompt_price double precision,
    completion_price double precision,
    updated_at timestamp with time zone,
    CONSTRAINT model_rates_pkey PRIMARY KEY (model_id)
);


ALTER TABLE public.model_rates OWNER TO tladmin;

--
-- Name: translation_regions; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.translation_regions (
    id uuid DEFAULT public.uuid_generate_v4() NOT NULL,
    translation_id uuid NOT NULL,
    region_id uuid NOT NULL,
    source_text text,
    translated_text text,
    translation_notes text,
    emotion text,
    tone text,
    confidence double precision,
    is_manually_edited boolean DEFAULT false,
    edited_at timestamp with time zone,
    edited_by uuid
);


ALTER TABLE public.translation_regions OWNER TO tladmin;

--
-- Name: translations; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.translations (
    id uuid DEFAULT public.uuid_generate_v4() NOT NULL,
    conversation_id uuid NOT NULL,
    source_language text NOT NULL,
    target_language text NOT NULL,
    is_intermediate_translation boolean DEFAULT false,
    model text,
    version integer DEFAULT 1 NOT NULL,
    is_current boolean DEFAULT true,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);


ALTER TABLE public.translations OWNER TO tladmin;

--
-- Name: users; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.users (
    id uuid NOT NULL,
    created_at timestamp(6) with time zone NOT NULL,
    display_name character varying(255) NOT NULL,
    email character varying(255) NOT NULL,
    password_hash character varying(255) NOT NULL,
    role character varying(255) NOT NULL
);


ALTER TABLE public.users OWNER TO tladmin;

--
-- Name: volumes; Type: TABLE; Schema: public; Owner: tladmin
--

CREATE TABLE public.volumes (
    id uuid DEFAULT public.uuid_generate_v4() NOT NULL,
    series_id uuid NOT NULL,
    volume_number integer NOT NULL,
    title text
);


ALTER TABLE public.volumes OWNER TO tladmin;

--
-- Name: chapters chapters_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.chapters
    ADD CONSTRAINT chapters_pkey PRIMARY KEY (id);


--
-- Name: conversation_regions conversation_regions_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.conversation_regions
    ADD CONSTRAINT conversation_regions_pkey PRIMARY KEY (conversation_id, region_id);


--
-- Name: conversations conversations_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.conversations
    ADD CONSTRAINT conversations_pkey PRIMARY KEY (id);


--
-- Name: flyway_schema_history flyway_schema_history_pk; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.flyway_schema_history
    ADD CONSTRAINT flyway_schema_history_pk PRIMARY KEY (installed_rank);


--
-- Name: images images_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.images
    ADD CONSTRAINT images_pkey PRIMARY KEY (id);


--
-- Name: job_costs job_costs_pkey; Type: CONSTRAINT; Schema: public; Owner: postgres
--

ALTER TABLE ONLY public.job_costs
    ADD CONSTRAINT job_costs_pkey PRIMARY KEY (id);


--
-- Name: jobs jobs_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.jobs
    ADD CONSTRAINT jobs_pkey PRIMARY KEY (id);


--
-- Name: layer_edit_history layer_edit_history_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layer_edit_history
    ADD CONSTRAINT layer_edit_history_pkey PRIMARY KEY (id);


--
-- Name: layer_elements layer_elements_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layer_elements
    ADD CONSTRAINT layer_elements_pkey PRIMARY KEY (id);


--
-- Name: layers layers_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layers
    ADD CONSTRAINT layers_pkey PRIMARY KEY (id);


--
-- Name: ocr_regions ocr_regions_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.ocr_regions
    ADD CONSTRAINT ocr_regions_pkey PRIMARY KEY (id);


--
-- Name: pages pages_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.pages
    ADD CONSTRAINT pages_pkey PRIMARY KEY (id);


--
-- Name: panels panels_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.panels
    ADD CONSTRAINT panels_pkey PRIMARY KEY (id);


--
-- Name: queue_job queue_job_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.queue_job
    ADD CONSTRAINT queue_job_pkey PRIMARY KEY (id);


--
-- Name: search_index search_index_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.search_index
    ADD CONSTRAINT search_index_pkey PRIMARY KEY (id);


--
-- Name: series series_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.series
    ADD CONSTRAINT series_pkey PRIMARY KEY (id);


--
-- Name: system_settings system_settings_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.system_settings
    ADD CONSTRAINT system_settings_pkey PRIMARY KEY (setting_key);


--
-- Name: translation_regions translation_regions_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.translation_regions
    ADD CONSTRAINT translation_regions_pkey PRIMARY KEY (id);


--
-- Name: translations translations_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.translations
    ADD CONSTRAINT translations_pkey PRIMARY KEY (id);


--
-- Name: users uk_6dotkott2kjsp8vw4d0m25fb7; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT uk_6dotkott2kjsp8vw4d0m25fb7 UNIQUE (email);


--
-- Name: pages ukrurl6v5n4lkcpgcveglho9kct; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.pages
    ADD CONSTRAINT ukrurl6v5n4lkcpgcveglho9kct UNIQUE (chapter_id, page_number);


--
-- Name: chapters uktnbdlppu59akux8v9ns6cqnht; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.chapters
    ADD CONSTRAINT uktnbdlppu59akux8v9ns6cqnht UNIQUE (series_id, chapter_number);


--
-- Name: users users_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_pkey PRIMARY KEY (id);


--
-- Name: volumes volumes_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.volumes
    ADD CONSTRAINT volumes_pkey PRIMARY KEY (id);


--
-- Name: volumes volumes_series_id_volume_number_key; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.volumes
    ADD CONSTRAINT volumes_series_id_volume_number_key UNIQUE (series_id, volume_number);


--
-- Name: flyway_schema_history_s_idx; Type: INDEX; Schema: public; Owner: tladmin
--

CREATE INDEX flyway_schema_history_s_idx ON public.flyway_schema_history USING btree (success);


--
-- Name: idx_job_costs_image; Type: INDEX; Schema: public; Owner: postgres
--

CREATE INDEX idx_job_costs_image ON public.job_costs USING btree (image_id);


--
-- Name: idx_job_costs_created; Type: INDEX; Schema: public; Owner: postgres
--

-- Every cost panel in config/grafana/dashboards/pipeline.json filters on created_at and nothing
-- else; without this each one is a sequential scan of the whole table.
CREATE INDEX idx_job_costs_created ON public.job_costs USING btree (created_at);

CREATE UNIQUE INDEX uq_job_costs_origin_call ON public.job_costs USING btree (origin_job_id, call_id) WHERE call_id IS NOT NULL;


--
-- Name: page_render_jobs_input_idx; Type: INDEX; Schema: public; Owner: tladmin
--

-- page_scene.rs and jobs/recovery.rs look a render job up by its input triple.
CREATE INDEX page_render_jobs_input_idx ON public.page_render_jobs USING btree (page_id, page_revision, logical_scene_sha256);


--
-- Name: layer_elements fk7qyvypb91ygmpsr7fdb7uqblm; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layer_elements
    ADD CONSTRAINT fk7qyvypb91ygmpsr7fdb7uqblm FOREIGN KEY (layer_id) REFERENCES public.layers(id) ON DELETE CASCADE;


--
-- Name: conversations fka6hou4fwxlrlvitp3rubjjf8c; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.conversations
    ADD CONSTRAINT fka6hou4fwxlrlvitp3rubjjf8c FOREIGN KEY (page_id) REFERENCES public.pages(id) ON DELETE CASCADE;


--
-- Name: layers fkau8kwbguf2qow98iracihu77n; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layers
    ADD CONSTRAINT fkau8kwbguf2qow98iracihu77n FOREIGN KEY (page_id) REFERENCES public.pages(id) ON DELETE CASCADE;


--
-- Name: layers layers_parent_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layers
    ADD CONSTRAINT layers_parent_id_fkey FOREIGN KEY (parent_id) REFERENCES public.layers(id) ON DELETE SET NULL;


--
-- Name: layer_ops layer_ops_pkey; Type: CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layer_ops
    ADD CONSTRAINT layer_ops_pkey PRIMARY KEY (id);


--
-- Name: layer_ops layer_ops_page_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layer_ops
    ADD CONSTRAINT layer_ops_page_id_fkey FOREIGN KEY (page_id) REFERENCES public.pages(id) ON DELETE CASCADE;


--
-- Name: idx_layer_ops_page_seq; Type: INDEX; Schema: public; Owner: tladmin
--

CREATE INDEX idx_layer_ops_page_seq ON public.layer_ops USING btree (page_id, seq);


--
-- Name: panels fkb3niaaf0w6mihxyi333g41bd6; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.panels
    ADD CONSTRAINT fkb3niaaf0w6mihxyi333g41bd6 FOREIGN KEY (image_id) REFERENCES public.images(id) ON DELETE CASCADE;


--
-- Name: pages fkffjcfkm11uokm4hqkj7congun; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.pages
    ADD CONSTRAINT fkffjcfkm11uokm4hqkj7congun FOREIGN KEY (chapter_id) REFERENCES public.chapters(id) ON DELETE CASCADE;


--
-- Name: pages fki0j04aiibciea31rbwukp7x3; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.pages
    ADD CONSTRAINT fki0j04aiibciea31rbwukp7x3 FOREIGN KEY (image_id) REFERENCES public.images(id) ON DELETE CASCADE;


--
-- Name: series fkit9xuhijj1sr30xihwikew938; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.series
    ADD CONSTRAINT fkit9xuhijj1sr30xihwikew938 FOREIGN KEY (created_by) REFERENCES public.users(id);


--
-- Name: ocr_regions fkk0ts4meid7kfysedx1cafn2vc; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.ocr_regions
    ADD CONSTRAINT fkk0ts4meid7kfysedx1cafn2vc FOREIGN KEY (page_id) REFERENCES public.pages(id) ON DELETE CASCADE;


--
-- Name: chapters fklni0nmcuoug1owwvftxhess9k; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.chapters
    ADD CONSTRAINT fklni0nmcuoug1owwvftxhess9k FOREIGN KEY (series_id) REFERENCES public.series(id) ON DELETE CASCADE;


--
-- Name: layer_elements fko8nydt1pgfewqm1gm57i78fip; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layer_elements
    ADD CONSTRAINT fko8nydt1pgfewqm1gm57i78fip FOREIGN KEY (region_id) REFERENCES public.ocr_regions(id);


--
-- Name: images fkp1m9f9rm7xy8nk7a820dvh6c4; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.images
    ADD CONSTRAINT fkp1m9f9rm7xy8nk7a820dvh6c4 FOREIGN KEY (created_by) REFERENCES public.users(id);


--
-- Name: layer_edit_history fkrmw18ccw1ycma9r1kj9p1dwov; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layer_edit_history
    ADD CONSTRAINT fkrmw18ccw1ycma9r1kj9p1dwov FOREIGN KEY (layer_element_id) REFERENCES public.layer_elements(id) ON DELETE CASCADE;


--
-- Name: layer_edit_history fks18okmd6rg7202f0rv03v9rgh; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.layer_edit_history
    ADD CONSTRAINT fks18okmd6rg7202f0rv03v9rgh FOREIGN KEY (edited_by) REFERENCES public.users(id);


--
-- Name: ocr_regions fktpw0jna8ias7s8htrwrtlx3kw; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.ocr_regions
    ADD CONSTRAINT fktpw0jna8ias7s8htrwrtlx3kw FOREIGN KEY (panel_id) REFERENCES public.panels(id);


--
-- Name: job_costs job_costs_image_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: postgres
--

ALTER TABLE ONLY public.job_costs
    ADD CONSTRAINT job_costs_image_id_fkey FOREIGN KEY (image_id) REFERENCES public.images(id) ON DELETE CASCADE;


--
-- Name: job_costs job_costs_job_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: postgres
--

-- SET NULL, not CASCADE. Spend outlives the job that incurred it: `DELETE FROM jobs WHERE status =
-- ANY(...)` is a user-facing "clear jobs" action (routes/jobs.rs), so under CASCADE one click would
-- delete the cost history behind every spend panel in Grafana. Blanking the link keeps the row,
-- which is still attached to a live image and still true.
ALTER TABLE ONLY public.job_costs
    ADD CONSTRAINT job_costs_job_id_fkey FOREIGN KEY (job_id) REFERENCES public.jobs(id) ON DELETE SET NULL;


--
-- Name: translation_regions translation_regions_translation_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.translation_regions
    ADD CONSTRAINT translation_regions_translation_id_fkey FOREIGN KEY (translation_id) REFERENCES public.translations(id) ON DELETE CASCADE;


--
-- Name: page_scene_snapshots page_scene_snapshots_page_fkey; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.page_scene_snapshots
    ADD CONSTRAINT page_scene_snapshots_page_fkey FOREIGN KEY (page_id) REFERENCES public.pages(id) ON DELETE CASCADE;

--
-- Name: page_render_jobs page_render_jobs_job_fkey; Type: FK CONSTRAINT; Schema: public; Owner: tladmin
--

ALTER TABLE ONLY public.page_render_jobs
    ADD CONSTRAINT page_render_jobs_job_fkey FOREIGN KEY (job_id) REFERENCES public.jobs(id) ON DELETE CASCADE;

--
-- PostgreSQL database dump complete
--


