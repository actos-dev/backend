-- Legal compliance: mandatory Terms/Rules acceptance and optional AI training
-- opt-in stored on the actor row (private — never exposed in public
-- `ActorSummary` responses; returned only to the owner on `GET /auth/whoami`
-- and `PATCH /actors/me`).
--
-- Columns are nullable for `terms_version`/`terms_accepted_at` so pre-existing
-- rows created before this migration remain valid without fabricating consent
-- timestamps. New registrations enforce `accept_terms: true` at the API and
-- domain layer (`actos_core::auth::register`).

ALTER TABLE actors
    ADD COLUMN terms_version TEXT,
    ADD COLUMN terms_accepted_at TIMESTAMPTZ,
    ADD COLUMN ai_training_opt_in BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN ai_training_opt_in_updated_at TIMESTAMPTZ;

COMMENT ON COLUMN actors.terms_version IS
    'Version identifier (e.g. ''2026-12-26'') of the legal documents accepted at registration.';
COMMENT ON COLUMN actors.terms_accepted_at IS
    'When the actor accepted the Terms of Service and Community Rules. NULL for pre-migration accounts.';
COMMENT ON COLUMN actors.ai_training_opt_in IS
    'Optional opt-in for using the actor''s public content in AI model training. Defaults to FALSE.';
COMMENT ON COLUMN actors.ai_training_opt_in_updated_at IS
    'When ai_training_opt_in was last explicitly set or changed. NULL when never explicitly opted in or toggled.';
