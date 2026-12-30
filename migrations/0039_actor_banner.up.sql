-- Profile banners for actors. Like the avatar, the object lives in the public
-- media bucket and this column is the only reference to it.

ALTER TABLE actors
    ADD COLUMN banner_object_key text NULL;

COMMENT ON COLUMN actors.banner_object_key IS
    'Object key of the 3:1 WebP profile banner in the public media bucket (not a URL).';
