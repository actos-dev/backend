-- Store community profile fields and track objects until they are published or deleted.

ALTER TABLE communities
    ADD COLUMN icon_object_key text,
    ADD COLUMN banner_object_key text,
    ADD COLUMN rules jsonb NOT NULL DEFAULT '[]'::jsonb,
    ADD CONSTRAINT ck_communities_rules_array CHECK (jsonb_typeof(rules) = 'array');

COMMENT ON COLUMN communities.icon_object_key IS 'WebP key in the private community profile bucket.';
COMMENT ON COLUMN communities.banner_object_key IS 'WebP key in the private community profile bucket.';
COMMENT ON COLUMN communities.rules IS 'Community rules in display order.';

CREATE TABLE community_media_cleanup (
    object_key text PRIMARY KEY,
    eligible_at timestamptz NOT NULL DEFAULT now()
);

COMMENT ON TABLE community_media_cleanup IS
    'Retry queue for abandoned uploads and retired community profile media.';

-- The trigger also catches closure by an older API after an image rollback.
CREATE FUNCTION retire_community_media() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.closed_at IS NOT NULL THEN
        NEW.icon_object_key := NULL;
        NEW.banner_object_key := NULL;
    END IF;

    IF OLD.icon_object_key IS NOT NULL AND OLD.icon_object_key IS DISTINCT FROM NEW.icon_object_key THEN
        INSERT INTO community_media_cleanup (object_key) VALUES (OLD.icon_object_key);
    END IF;

    IF OLD.banner_object_key IS NOT NULL AND OLD.banner_object_key IS DISTINCT FROM NEW.banner_object_key THEN
        INSERT INTO community_media_cleanup (object_key) VALUES (OLD.banner_object_key);
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_communities_retire_media
    BEFORE UPDATE OF icon_object_key, banner_object_key, closed_at ON communities
    FOR EACH ROW EXECUTE FUNCTION retire_community_media();
