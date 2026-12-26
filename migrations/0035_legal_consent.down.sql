-- Revert migration 0035 (legal consent fields on actors).

ALTER TABLE actors
    DROP COLUMN terms_version,
    DROP COLUMN terms_accepted_at,
    DROP COLUMN ai_training_opt_in,
    DROP COLUMN ai_training_opt_in_updated_at;
