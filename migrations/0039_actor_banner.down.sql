-- Objects referenced by the dropped column are left in storage.

ALTER TABLE actors
    DROP COLUMN banner_object_key;
