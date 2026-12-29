-- Remove community profile fields and their media cleanup queue.

DROP TRIGGER trg_communities_retire_media ON communities;
DROP FUNCTION retire_community_media();
DROP TABLE community_media_cleanup;

ALTER TABLE communities
    DROP CONSTRAINT ck_communities_rules_array,
    DROP COLUMN rules,
    DROP COLUMN banner_object_key,
    DROP COLUMN icon_object_key;
