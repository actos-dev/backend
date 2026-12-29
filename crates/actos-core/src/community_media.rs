//! Image storage for community profiles. Keys in the private bucket are never public URLs.

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    auth::Grant,
    community::lock_community_for_edit,
    error::Result,
    media::{self, ProcessedImage},
    storage::Storage,
    text::normalize_text,
};

#[derive(Clone, Copy)]
pub enum Slot {
    Icon,
    Banner,
}

impl Slot {
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::Icon => "icon",
            Self::Banner => "banner",
        }
    }

    const fn size(self) -> (u32, u32) {
        match self {
            Self::Icon => (1, 512),
            Self::Banner => (3, 500),
        }
    }
}

pub struct VisibleImage {
    pub object_key: String,
    pub is_public: bool,
}

/// Reads the current key and visibility in one snapshot, with the same access check as community content.
///
/// # Errors
/// Returns a database error or `NotFound` if the community or requested image is inaccessible.
pub async fn visible_image(
    pool: &PgPool,
    name: &str,
    viewer_communities: &[i64],
    slot: Slot,
    version: Option<&str>,
) -> Result<VisibleImage> {
    let name = normalize_text(name);
    let row = sqlx::query!(
        r#"SELECT CASE WHEN $3 THEN icon_object_key ELSE banner_object_key END AS "object_key?",
                  (visibility = 'public') AS "is_public!"
           FROM communities
           WHERE name = $1 AND closed_at IS NULL AND content_visible_to(id, $2)"#,
        name,
        viewer_communities,
        matches!(slot, Slot::Icon),
    )
    .fetch_optional(pool)
    .await?
    .ok_or(crate::Error::NotFound("community image"))?;

    let object_key = row
        .object_key
        .filter(|key| version.is_none_or(|version| key == version))
        .ok_or(crate::Error::NotFound("community image"))?;
    Ok(VisibleImage {
        object_key,
        is_public: row.is_public,
    })
}

/// Publishes a newly encoded image after checking edit access under the community row lock.
///
/// # Errors
/// Returns edit access, validation, storage or database errors.
pub async fn set(
    pool: &PgPool,
    storage: &Storage,
    actor_id: i64,
    permissions: &[Grant],
    name: &str,
    slot: Slot,
    (bytes, max_bytes): (&[u8], usize),
) -> Result<(String, String)> {
    let (aspect_width, max_height) = slot.size();
    let image = media::process_community_image(bytes, max_bytes, aspect_width, max_height).await?;
    let key = format!("{}.webp", Uuid::now_v7());

    // Register before touching storage so even an interrupted request is recoverable.
    sqlx::query!(
        "INSERT INTO community_media_cleanup (object_key, eligible_at) VALUES ($1, now() + interval '1 hour')",
        key,
    )
    .execute(pool)
    .await?;

    let mut tx = pool.begin().await?;
    let community = lock_community_for_edit(&mut tx, actor_id, permissions, name).await?;
    // Deleting this row holds its lock until commit. A failed publish leaves the
    // staging entry eligible for collection, while a committed object is never queued.
    sqlx::query!(
        "DELETE FROM community_media_cleanup WHERE object_key = $1 RETURNING object_key",
        key,
    )
    .fetch_one(&mut *tx)
    .await?;
    let storage = storage.community_profile();
    storage
        .put_object(&key, image, ProcessedImage::mime_type())
        .await?;
    write_slot(&mut tx, community.id, slot, Some(&key)).await?;
    tx.commit().await?;

    let previous = match slot {
        Slot::Icon => community.icon_object_key,
        Slot::Banner => community.banner_object_key,
    };
    if let Some(previous) = previous {
        try_delete(pool, &storage, &previous).await;
    }

    Ok((community.name, key))
}

/// Clears an image slot. An already empty slot is a no-op.
///
/// # Errors
/// Returns edit access or database errors.
pub async fn clear(
    pool: &PgPool,
    storage: &Storage,
    actor_id: i64,
    permissions: &[Grant],
    name: &str,
    slot: Slot,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let community = lock_community_for_edit(&mut tx, actor_id, permissions, name).await?;
    let previous = match slot {
        Slot::Icon => community.icon_object_key,
        Slot::Banner => community.banner_object_key,
    };

    if let Some(previous) = previous {
        write_slot(&mut tx, community.id, slot, None).await?;
        tx.commit().await?;
        try_delete(pool, &storage.community_profile(), &previous).await;
    }

    Ok(())
}

async fn write_slot(tx: &mut PgConnection, id: i64, slot: Slot, key: Option<&str>) -> Result<()> {
    let is_icon = matches!(slot, Slot::Icon);
    sqlx::query!(
        r#"UPDATE communities
           SET icon_object_key = CASE WHEN $2 THEN $3 ELSE icon_object_key END,
               banner_object_key = CASE WHEN $2 THEN banner_object_key ELSE $3 END,
               updated_at = now()
           WHERE id = $1"#,
        id,
        is_icon,
        key,
    )
    .execute(tx)
    .await?;
    Ok(())
}

async fn try_delete(pool: &PgPool, storage: &Storage, key: &str) {
    let result = async {
        storage.delete_object(key).await?;
        sqlx::query!(
            "DELETE FROM community_media_cleanup WHERE object_key = $1",
            key
        )
        .execute(pool)
        .await?;
        Ok::<_, crate::Error>(())
    }
    .await;

    if let Err(error) = result {
        tracing::warn!(%error, "community media deletion left queued for retry");
    }
}

// The periodic media job already holds its advisory lock.
pub(crate) async fn purge(conn: &mut PgConnection, storage: &Storage) -> Result<u64> {
    use sqlx::Connection as _;

    let storage = storage.community_profile();
    let mut purged = 0;

    // Lock staged uploads as well as retired objects: a queued upload may
    // still publish if it successfully claims the entry before this job does.
    loop {
        let mut tx = conn.begin().await?;
        let keys = sqlx::query_scalar!(
            r#"SELECT object_key FROM community_media_cleanup WHERE eligible_at <= now()
               ORDER BY eligible_at, object_key LIMIT 100 FOR UPDATE SKIP LOCKED"#,
        )
        .fetch_all(&mut *tx)
        .await?;

        if keys.is_empty() {
            break;
        }

        for key in &keys {
            storage.delete_object(key).await?;
        }
        purged += sqlx::query!(
            "DELETE FROM community_media_cleanup WHERE object_key = ANY($1)",
            &keys,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
    }

    Ok(purged)
}
