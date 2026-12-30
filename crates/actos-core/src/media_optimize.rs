//! One-off maintenance: shrink images stored before photo uploads became
//! lossy (see `crate::media`), and rotate ones stored sideways.
//!
//! The uploaded file is not kept, so whether a stored lossless WebP was a
//! photo is inferred from how well it compresses: a photo shrinks to roughly a
//! tenth, a screenshot or chart only to a quarter or half. Below
//! [`PHOTO_RATIO`] the lossy version replaces it; everything else is left
//! exactly as it is.
//!
//! The EXIF orientation is gone too, so rotation is never guessed: the
//! operator names the object and the angle.
//!
//! Every replacement gets a **new** object key. Media is served as
//! `immutable` for a year, so rewriting an object in place would leave the
//! CDN and clients on the old bytes.

use std::collections::HashMap;

use image::metadata::Orientation;
use sqlx::PgPool;

use crate::{
    attachment::{self, sha256_hex, thumbnail_key_for},
    error::{Error, Result},
    id::IdCodec,
    media::{self, ProcessedImage, Reencoded},
    storage::Storage,
};

/// A lossless image is treated as a photo when its lossy version is at most
/// this fraction of its size. On the images live in December 2026, photos
/// came out at 0.09–0.15 and screenshots and charts at 0.22–0.51.
pub const PHOTO_RATIO: f64 = 0.18;

/// What to do, chosen by the operator.
#[derive(Debug, Default)]
pub struct Options {
    /// `false` only reports what would change.
    pub apply: bool,
    /// Attachment object key → clockwise rotation.
    pub rotations: HashMap<String, Orientation>,
}

/// Totals of a run.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub replaced: usize,
    pub kept: usize,
    pub failed: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
}

enum Owner {
    Attachment(i64),
    Avatar,
}

struct Item {
    owner: Owner,
    actor_id: i64,
    object_key: String,
}

/// Checks every live attachment and avatar, one at a time. A failure on one
/// image is logged, counted and does not stop the rest. Safe to run again:
/// images that are already lossy are skipped.
///
/// # Errors
/// Listing the images fails, or a requested rotation names no live
/// attachment (checked before anything is changed).
pub async fn run(
    pool: &PgPool,
    storage: &Storage,
    id_codec: &IdCodec,
    options: &Options,
) -> Result<Report> {
    let items = list(pool).await?;
    for key in options.rotations.keys() {
        let known = items
            .iter()
            .any(|i| matches!(i.owner, Owner::Attachment(_)) && i.object_key == *key);
        if !known {
            return Err(Error::Validation(format!(
                "no live attachment has the object key {key}"
            )));
        }
    }

    let mut report = Report::default();
    for item in items {
        let rotation = options.rotations.get(&item.object_key).copied();
        match one(pool, storage, id_codec, &item, rotation, options.apply).await {
            Ok(Some((before, after))) => {
                report.replaced += 1;
                report.bytes_before += before;
                report.bytes_after += after;
            }
            Ok(None) => report.kept += 1,
            Err(err) => {
                report.failed += 1;
                tracing::error!(object_key = %item.object_key, error = %err, "image failed");
            }
        }
    }
    Ok(report)
}

async fn list(pool: &PgPool) -> Result<Vec<Item>> {
    let attachments = sqlx::query!(
        r#"
        SELECT a.id, a.actor_id, a.object_key
        FROM attachments a
        JOIN contents c ON c.id = a.content_id
        WHERE c.deleted_at IS NULL AND a.removed_at IS NULL
        ORDER BY a.id
        "#
    )
    .fetch_all(pool)
    .await?;
    let avatars = sqlx::query!(
        r#"
        SELECT id, avatar_object_key AS "object_key!"
        FROM actors
        WHERE avatar_object_key IS NOT NULL AND deleted_at IS NULL
        ORDER BY id
        "#
    )
    .fetch_all(pool)
    .await?;

    let mut items: Vec<Item> = attachments
        .into_iter()
        .map(|r| Item {
            owner: Owner::Attachment(r.id),
            actor_id: r.actor_id,
            object_key: r.object_key,
        })
        .collect();
    items.extend(avatars.into_iter().map(|r| Item {
        owner: Owner::Avatar,
        actor_id: r.id,
        object_key: r.object_key,
    }));
    Ok(items)
}

/// `Some((before, after))` when the image was, or in a dry run would be,
/// replaced.
async fn one(
    pool: &PgPool,
    storage: &Storage,
    id_codec: &IdCodec,
    item: &Item,
    rotation: Option<Orientation>,
    apply: bool,
) -> Result<Option<(usize, usize)>> {
    let bytes = storage.get_object(&item.object_key).await?;
    let before = bytes.len();
    let image = tokio::task::spawn_blocking(move || choose(&bytes, rotation))
        .await
        .map_err(|e| Error::Internal(format!("image processing task failed: {e}")))??;

    let Some(image) = image else {
        tracing::info!(object_key = %item.object_key, before, "kept");
        return Ok(None);
    };
    let after = image.data.len();
    if !apply {
        tracing::info!(object_key = %item.object_key, before, after, ?rotation, "would replace");
        return Ok(Some((before, after)));
    }

    let new_key = attachment::object_key_uret(id_codec, item.actor_id)?;
    match replace(pool, storage, item, &new_key, image).await {
        Ok(true) => {}
        Ok(false) => {
            delete(storage, item, &new_key).await;
            tracing::info!(object_key = %item.object_key, "changed meanwhile, kept");
            return Ok(None);
        }
        Err(err) => {
            delete(storage, item, &new_key).await;
            return Err(err);
        }
    }
    delete(storage, item, &item.object_key).await;
    tracing::info!(object_key = %item.object_key, %new_key, before, after, ?rotation, "replaced");
    Ok(Some((before, after)))
}

/// The replacement for a stored image, or `None` to leave it alone.
fn choose(bytes: &[u8], rotation: Option<Orientation>) -> Result<Option<ProcessedImage>> {
    let turn = rotation.unwrap_or(Orientation::NoTransforms);
    let Reencoded {
        image,
        source_lossy,
    } = media::reencode_stored(bytes, turn, true)?;

    #[allow(clippy::cast_precision_loss)]
    let is_photo = image.data.len() as f64 <= bytes.len() as f64 * PHOTO_RATIO;
    match (rotation, source_lossy || is_photo) {
        // Re-encoding a lossy image again would only lose detail.
        (None, _) if source_lossy => Ok(None),
        (_, true) => Ok(Some(image)),
        (Some(_), false) => Ok(Some(media::reencode_stored(bytes, turn, false)?.image)),
        (None, false) => Ok(None),
    }
}

/// Uploads the new objects, then points the row at them. `false` when the row
/// no longer refers to the old object (deleted or changed while we worked).
async fn replace(
    pool: &PgPool,
    storage: &Storage,
    item: &Item,
    new_key: &str,
    image: ProcessedImage,
) -> Result<bool> {
    let mime = ProcessedImage::mime_type();
    let updated = match item.owner {
        Owner::Attachment(id) => {
            let checksum = sha256_hex(&image.data);
            let byte_size = i64::try_from(image.data.len())
                .map_err(|_| Error::Internal("file size does not fit in i64".to_owned()))?;
            let (width, height) = (
                i32::try_from(image.width).ok(),
                i32::try_from(image.height).ok(),
            );
            storage.put_object(new_key, image.data, mime).await?;
            storage
                .put_object(&thumbnail_key_for(new_key), image.thumbnail, mime)
                .await?;
            sqlx::query!(
                r#"
                UPDATE attachments
                SET object_key = $3, byte_size = $4, width = $5, height = $6, checksum_sha256 = $7
                WHERE id = $1 AND object_key = $2
                "#,
                id,
                item.object_key,
                new_key,
                byte_size,
                width,
                height,
                checksum,
            )
            .execute(pool)
            .await?
        }
        Owner::Avatar => {
            storage.put_object(new_key, image.data, mime).await?;
            sqlx::query!(
                r#"UPDATE actors SET avatar_object_key = $3 WHERE id = $1 AND avatar_object_key = $2"#,
                item.actor_id,
                item.object_key,
                new_key,
            )
            .execute(pool)
            .await?
        }
    };
    Ok(updated.rows_affected() == 1)
}

/// A leftover object costs space, not correctness: log it and move on.
async fn delete(storage: &Storage, item: &Item, key: &str) {
    let mut keys = vec![key.to_owned()];
    if matches!(item.owner, Owner::Attachment(_)) {
        keys.push(thumbnail_key_for(key));
    }
    for key in keys {
        if let Err(err) = storage.delete_object(&key).await {
            tracing::warn!(object_key = %key, error = %err, "could not delete object");
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;

    fn lossless(image: &image::RgbImage) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut out, image::ImageFormat::WebP)
            .expect("encode");
        out.into_inner()
    }

    /// Smooth shapes plus sensor-like noise: expensive losslessly.
    fn photo() -> Vec<u8> {
        let mut seed = 1u32;
        lossless(&image::RgbImage::from_fn(400, 300, |x, y| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 24) % 7;
            let v = |n: u32| u8::try_from((n + noise) % 256).expect("byte");
            image::Rgb([v(x / 3), v(y / 2), v((x + y) / 5)])
        }))
    }

    fn drawing() -> Vec<u8> {
        lossless(&image::RgbImage::from_fn(400, 300, |x, y| {
            image::Rgb([if (x / 40 + y / 40) % 2 == 0 { 20 } else { 230 }; 3])
        }))
    }

    #[test]
    fn photo_shrinks_once_and_drawing_is_kept() {
        let source = photo();
        let small = choose(&source, None).expect("photo").expect("replaced");
        assert!(small.data.len() * 5 < source.len());
        assert!(choose(&small.data, None).expect("again").is_none());
        assert!(choose(&drawing(), None).expect("drawing").is_none());
    }

    #[test]
    fn rotation_applies_to_photos_and_drawings() {
        for (source, lossy) in [(photo(), true), (drawing(), false)] {
            let turned = choose(&source, Some(Orientation::Rotate270))
                .expect("rotate")
                .expect("replaced");
            assert_eq!((turned.width, turned.height), (300, 400));
            let again = media::reencode_stored(&turned.data, Orientation::NoTransforms, true)
                .expect("decode");
            assert_eq!(again.source_lossy, lossy);
        }
    }
}
