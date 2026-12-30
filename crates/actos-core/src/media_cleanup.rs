//! Periodic purge of media objects belonging to soft-deleted actors and
//! contents past the retention window, and of images removed by an edit.
//!
//! Uses a dedicated PostgreSQL advisory lock (distinct from `tag::cleanup_unused`,
//! `feed::recompute_hot_scores`, and `moderation::run_pending_jobs`) so only one
//! instance runs the purge at a time.

use sqlx::PgPool;

use crate::{
    attachment,
    error::Result,
    storage::{Storage, StorageError},
};

/// PostgreSQL advisory lock key dedicated to deleted media cleanup.
///
/// Do not change once deployed; existing keys are:
/// - `0x0AC7_0300` (`moderation::run_pending_jobs`)
/// - `0x0AC7_0510` (`tag::cleanup_unused`)
/// - `0x0AC7_0512` (`feed::recompute_hot_scores`)
const MEDIA_PURGE_ADVISORY_LOCK_KEY: i64 = 0x0AC7_0514;

struct ExpiredAvatarRow {
    id: i64,
    avatar_object_key: String,
}

struct ExpiredBannerRow {
    id: i64,
    banner_object_key: String,
}

struct ExpiredAttachmentRow {
    id: i64,
    object_key: String,
}

/// Deletes an object from storage, treating already-missing objects as success
/// so repeated purge runs remain idempotent.
async fn delete_object_idempotent(storage: &Storage, object_key: &str) -> Result<()> {
    match storage.delete_object(object_key).await {
        Ok(()) => Ok(()),
        Err(StorageError::Unreachable(msg)) if is_not_found_error(&msg) => {
            tracing::debug!(object_key, "media object already absent during purge");
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

fn is_not_found_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("nosuchkey") || lower.contains("not found") || lower.contains("404")
}

/// Purges avatars and banners of soft-deleted actors and attachments belonging to
/// soft-deleted contents or soft-deleted actors older than `retention_days`.
/// Also retries eligible community profile media deletions.
///
/// Returns the total number of purged media records.
///
/// # Errors
/// Returns [`crate::Error::Database`] on PostgreSQL failure or
/// [`crate::Error::Internal`] if object storage is unreachable for a reason
/// other than a missing object.
pub async fn purge_deleted_media(
    pool: &PgPool,
    storage: &Storage,
    retention_days: u32,
) -> Result<u64> {
    let mut conn = pool.acquire().await?;

    let locked = sqlx::query_scalar!(
        r#"SELECT pg_try_advisory_lock($1) AS "locked!""#,
        MEDIA_PURGE_ADVISORY_LOCK_KEY,
    )
    .fetch_one(&mut *conn)
    .await?;

    if !locked {
        tracing::debug!("deleted media purge is already running on another instance, skipping");
        return Ok(0);
    }

    let result = purge_with_lock(&mut conn, storage, retention_days).await;

    let unlock = sqlx::query_scalar!(
        r#"SELECT pg_advisory_unlock($1) AS "unlocked!""#,
        MEDIA_PURGE_ADVISORY_LOCK_KEY,
    )
    .fetch_one(&mut *conn)
    .await;

    if let Err(err) = unlock {
        tracing::warn!(error = %err, "failed to release deleted media purge advisory lock");
    }

    let purged = result?;

    if purged > 0 {
        tracing::info!(purged, retention_days, "purged expired deleted media");
    }

    Ok(purged)
}

async fn purge_with_lock(
    conn: &mut sqlx::PgConnection,
    storage: &Storage,
    retention_days: u32,
) -> Result<u64> {
    let days = i32::try_from(retention_days).unwrap_or(i32::MAX);
    let mut purged = 0;

    let expired_avatars = sqlx::query_as!(
        ExpiredAvatarRow,
        r#"
        SELECT id, avatar_object_key AS "avatar_object_key!"
        FROM actors
        WHERE deleted_at IS NOT NULL
          AND deleted_at < now() - make_interval(days => $1)
          AND avatar_object_key IS NOT NULL
        "#,
        days,
    )
    .fetch_all(&mut *conn)
    .await?;

    for row in expired_avatars {
        delete_object_idempotent(storage, &row.avatar_object_key).await?;

        let updated = sqlx::query!(
            r#"
            UPDATE actors
            SET avatar_object_key = NULL
            WHERE id = $1 AND avatar_object_key = $2
            "#,
            row.id,
            row.avatar_object_key,
        )
        .execute(&mut *conn)
        .await?;

        purged += updated.rows_affected();
    }

    let expired_banners = sqlx::query_as!(
        ExpiredBannerRow,
        r#"
        SELECT id, banner_object_key AS "banner_object_key!"
        FROM actors
        WHERE deleted_at IS NOT NULL
          AND deleted_at < now() - make_interval(days => $1)
          AND banner_object_key IS NOT NULL
        "#,
        days,
    )
    .fetch_all(&mut *conn)
    .await?;

    for row in expired_banners {
        delete_object_idempotent(storage, &row.banner_object_key).await?;

        let updated = sqlx::query!(
            r#"
            UPDATE actors
            SET banner_object_key = NULL
            WHERE id = $1 AND banner_object_key = $2
            "#,
            row.id,
            row.banner_object_key,
        )
        .execute(&mut *conn)
        .await?;

        purged += updated.rows_affected();
    }

    let expired_attachments = sqlx::query_as!(
        ExpiredAttachmentRow,
        r#"
        SELECT att.id, att.object_key
        FROM attachments att
        JOIN actors a ON a.id = att.actor_id
        JOIN contents c ON c.id = att.content_id
        WHERE (c.deleted_at IS NOT NULL AND c.deleted_at < now() - make_interval(days => $1))
           OR (a.deleted_at IS NOT NULL AND a.deleted_at < now() - make_interval(days => $1))
           OR (att.removed_at IS NOT NULL AND att.removed_at < now() - make_interval(days => $1))
        "#,
        days,
    )
    .fetch_all(&mut *conn)
    .await?;

    for row in expired_attachments {
        let thumb_key = attachment::thumbnail_key_for(&row.object_key);
        delete_object_idempotent(storage, &row.object_key).await?;
        delete_object_idempotent(storage, &thumb_key).await?;

        let deleted = sqlx::query!(r#"DELETE FROM attachments WHERE id = $1"#, row.id)
            .execute(&mut *conn)
            .await?;

        purged += deleted.rows_affected();
    }

    Ok(purged + crate::community_media::purge(conn, storage).await?)
}

#[cfg(test)]
mod tests {
    use super::is_not_found_error;

    #[test]
    fn recognizes_missing_object_errors() {
        assert!(is_not_found_error(
            "NoSuchKey: The specified key does not exist"
        ));
        assert!(is_not_found_error("service error: HTTP 404"));
        assert!(is_not_found_error("object not found"));
        assert!(!is_not_found_error("connection refused"));
        assert!(!is_not_found_error("access denied (403)"));
    }
}
