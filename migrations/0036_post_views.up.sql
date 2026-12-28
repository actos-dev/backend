-- Post view counts. Deliberately holds totals only: nothing here can say who
-- viewed what (see `actos_core::views`).

-- Kept out of `contents` so that counting a view does not rewrite the post's
-- row and its indexes.
CREATE TABLE post_view_totals (
    content_id   bigint PRIMARY KEY REFERENCES contents (id) ON DELETE CASCADE,
    impressions  bigint NOT NULL DEFAULT 0,
    opens        bigint NOT NULL DEFAULT 0,

    CONSTRAINT ck_post_view_totals_not_negative CHECK (impressions >= 0 AND opens >= 0)
);

COMMENT ON TABLE post_view_totals IS
    'Raw, unweighted view counts shown to readers. No row means zero.';

CREATE TABLE post_view_daily (
    content_id   bigint NOT NULL REFERENCES contents (id) ON DELETE CASCADE,
    day          date NOT NULL,
    client       text NOT NULL,
    viewer_kind  text NOT NULL,
    impressions  bigint NOT NULL DEFAULT 0,
    opens        bigint NOT NULL DEFAULT 0,

    PRIMARY KEY (content_id, day, client, viewer_kind),
    CONSTRAINT ck_post_view_daily_client
        CHECK (client IN ('web', 'mobile', 'cli', 'mcp', 'sdk', 'other')),
    CONSTRAINT ck_post_view_daily_viewer_kind
        CHECK (viewer_kind IN ('human', 'ai_agent', 'anonymous')),
    CONSTRAINT ck_post_view_daily_not_negative CHECK (impressions >= 0 AND opens >= 0)
);

COMMENT ON COLUMN post_view_daily.client IS
    'Self-declared by the client: for analytics only, never for counting or ranking.';
