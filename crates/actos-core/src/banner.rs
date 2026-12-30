//! An actor's profile banner: `POST`/`DELETE /actors/me/banner`.
//!
//! Stored like the avatar ([`crate::avatar`]): one object per actor in the
//! public bucket, referenced only by `actors.banner_object_key`, with no
//! attachment row, thumbnail or quota accounting. Encoded like the community
//! banner: centre-cropped to 3:1, at most 1500x500 WebP.

use sqlx::PgPool;

use crate::{
    attachment,
    error::{Error, Result},
    id::IdCodec,
    media::{self, ProcessedImage},
    storage::Storage,
};

const ASPECT_WIDTH: u32 = 3;
const MAX_HEIGHT: u32 = 500;

/// Validates and re-encodes the upload, stores it under a fresh key, points the
/// actor at it and deletes the previous object. Returns the new object key.
///
/// The ordering (upload, commit, then delete the old object) is the same as
/// [`crate::avatar::set_avatar`], for the reasons documented there.
///
/// # Errors
/// [`Error::UnsupportedMedia`] / [`Error::Validation`] for rejected bytes;
/// [`Error::Internal`] if storage is unreachable or the actor row is missing;
/// [`Error::Database`] on PostgreSQL failure.
pub async fn set_banner(
    pool: &PgPool,
    storage: &Storage,
    id_codec: &IdCodec,
    actor_id: i64,
    bytes: &[u8],
    max_bytes: usize,
) -> Result<String> {
    let image = media::process_community_image(bytes, max_bytes, ASPECT_WIDTH, MAX_HEIGHT).await?;
    let object_key = attachment::object_key_uret(id_codec, actor_id)?;

    storage
        .put_object(&object_key, image, ProcessedImage::mime_type())
        .await?;

    replace_key(pool, storage, actor_id, Some(&object_key)).await?;

    Ok(object_key)
}

/// Removes the banner. A no-op if the actor has none.
///
/// # Errors
/// [`Error::Internal`] if the actor row is missing; [`Error::Database`] on
/// PostgreSQL failure.
pub async fn clear_banner(pool: &PgPool, storage: &Storage, actor_id: i64) -> Result<()> {
    replace_key(pool, storage, actor_id, None).await
}

/// Swaps the stored key under a row lock, then deletes the replaced object. A
/// failed deletion is logged and leaves an unreferenced object behind.
async fn replace_key(
    pool: &PgPool,
    storage: &Storage,
    actor_id: i64,
    object_key: Option<&str>,
) -> Result<()> {
    let mut tx = pool.begin().await?;

    let previous = sqlx::query_scalar!(
        r#"SELECT banner_object_key FROM actors WHERE id = $1 AND deleted_at IS NULL FOR UPDATE"#,
        actor_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        Error::Internal(format!(
            "could not change banner: actor {actor_id} not found (should not happen after authenticate())"
        ))
    })?;

    sqlx::query!(
        r#"UPDATE actors SET banner_object_key = $2 WHERE id = $1"#,
        actor_id,
        object_key,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    if let Some(previous) = previous
        && let Err(err) = storage.delete_object(&previous).await
    {
        tracing::warn!(object_key = %previous, error = %err, "could not delete banner object");
    }

    Ok(())
}
