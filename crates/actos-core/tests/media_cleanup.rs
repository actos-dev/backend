//! Integration tests for `actos_core::media_cleanup::purge_deleted_media`.
//!
//! Uses a local stub HTTP server implementing S3 `DELETE` so tests verify the
//! exact object keys (including `.thumb.webp`) deleted without touching any
//! shared MinIO bucket.

use std::sync::{Arc, Mutex};

use actos_core::{Storage, attachment, config::StorageConfig, media_cleanup};
use sqlx::PgPool;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[allow(clippy::expect_used)]
async fn spawn_s3_delete_stub() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stub listener");
    let addr = listener.local_addr().expect("local addr");
    let deleted = Arc::new(Mutex::new(Vec::new()));
    let deleted_clone = Arc::clone(&deleted);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let deleted = Arc::clone(&deleted_clone);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                if let Some(first_line) = req.lines().next() {
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    if method == "DELETE" {
                        let key = path
                            .split('?')
                            .next()
                            .unwrap_or(path)
                            .trim_start_matches("/test-bucket/")
                            .to_owned();
                        if let Ok(mut guard) = deleted.lock() {
                            guard.push(key);
                        }
                    }
                }
                let _ = socket
                    .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            });
        }
    });

    (format!("http://{addr}"), deleted)
}

fn stub_storage(endpoint: String) -> Storage {
    Storage::new(&StorageConfig {
        endpoint: endpoint.clone(),
        region: "us-east-1".to_owned(),
        bucket: "test-bucket".to_owned(),
        access_key: "test".to_owned(),
        secret_key: "test".to_owned(),
        public_base_url: format!("{endpoint}/test-bucket"),
    })
}

#[allow(clippy::expect_used)]
#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn purges_only_expired_deleted_media(pool: PgPool) {
    let (endpoint, deleted_keys) = spawn_s3_delete_stub().await;
    let storage = stub_storage(endpoint);

    // 1. Soft-deleted actor past retention with avatar + attachment on live post
    let expired_actor: i64 = sqlx::query_scalar(
        "INSERT INTO actors (username, actor_type, avatar_object_key, banner_object_key, deleted_at)
         VALUES ('expired_actor', 'human', 'a_exp/avatar.webp', 'a_exp/banner.webp', now() - interval '31 days')
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("insert expired actor");

    let expired_actor_post: i64 = sqlx::query_scalar(
        "INSERT INTO contents (actor_id, content_type, title, body, path, depth)
         VALUES ($1, 'post', 'old', 'body', 'p1'::ltree, 0)
         RETURNING id",
    )
    .bind(expired_actor)
    .fetch_one(&pool)
    .await
    .expect("insert post");

    sqlx::query(
        "INSERT INTO attachments (actor_id, content_id, object_key, byte_size, mime_type, checksum_sha256)
         VALUES ($1, $2, 'a_exp/att.webp', 123, 'image/webp', repeat('a', 64))",
    )
    .bind(expired_actor)
    .bind(expired_actor_post)
    .execute(&pool)
    .await
    .expect("insert expired actor attachment");

    // 2. Soft-deleted actor within retention (must NOT be purged)
    let recent_actor: i64 = sqlx::query_scalar(
        "INSERT INTO actors (username, actor_type, avatar_object_key, banner_object_key, deleted_at)
         VALUES ('recent_actor', 'human', 'a_rec/avatar.webp', 'a_rec/banner.webp', now() - interval '10 days')
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("insert recent actor");

    // 3. Live actor with an expired soft-deleted post attachment (must be purged)
    //    and a live post attachment (must NOT be purged)
    let live_actor: i64 = sqlx::query_scalar(
        "INSERT INTO actors (username, actor_type, avatar_object_key, banner_object_key)
         VALUES ('live_actor', 'human', 'a_live/avatar.webp', 'a_live/banner.webp')
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("insert live actor");

    let expired_post: i64 = sqlx::query_scalar(
        "INSERT INTO contents (actor_id, content_type, title, body, path, depth, deleted_at)
         VALUES ($1, 'post', 'deleted', 'body', 'p2'::ltree, 0, now() - interval '35 days')
         RETURNING id",
    )
    .bind(live_actor)
    .fetch_one(&pool)
    .await
    .expect("insert expired post");

    let live_post: i64 = sqlx::query_scalar(
        "INSERT INTO contents (actor_id, content_type, title, body, path, depth)
         VALUES ($1, 'post', 'live', 'body', 'p3'::ltree, 0)
         RETURNING id",
    )
    .bind(live_actor)
    .fetch_one(&pool)
    .await
    .expect("insert live post");

    sqlx::query(
        "INSERT INTO attachments (actor_id, content_id, object_key, byte_size, mime_type, checksum_sha256)
         VALUES
           ($1, $2, 'a_live/expired.webp', 456, 'image/webp', repeat('b', 64)),
           ($1, $3, 'a_live/keep.webp', 789, 'image/webp', repeat('c', 64))",
    )
    .bind(live_actor)
    .bind(expired_post)
    .bind(live_post)
    .execute(&pool)
    .await
    .expect("insert attachments");

    let purged = media_cleanup::purge_deleted_media(&pool, &storage, 30)
        .await
        .expect("purge succeeds");

    // 1 expired avatar + 1 expired banner + 1 expired-actor attachment
    // + 1 expired-content attachment
    assert_eq!(purged, 4);

    let keys = deleted_keys.lock().expect("lock").clone();
    assert!(keys.contains(&"a_exp/avatar.webp".to_owned()), "{keys:?}");
    assert!(keys.contains(&"a_exp/banner.webp".to_owned()), "{keys:?}");
    assert!(!keys.contains(&"a_rec/banner.webp".to_owned()), "{keys:?}");
    assert!(!keys.contains(&"a_live/banner.webp".to_owned()), "{keys:?}");
    assert!(keys.contains(&"a_exp/att.webp".to_owned()), "{keys:?}");
    assert!(
        keys.contains(&attachment::thumbnail_key_for("a_exp/att.webp")),
        "{keys:?}"
    );
    assert!(keys.contains(&"a_live/expired.webp".to_owned()), "{keys:?}");
    assert!(
        keys.contains(&attachment::thumbnail_key_for("a_live/expired.webp")),
        "{keys:?}"
    );
    assert!(!keys.contains(&"a_rec/avatar.webp".to_owned()), "{keys:?}");
    assert!(!keys.contains(&"a_live/avatar.webp".to_owned()), "{keys:?}");
    assert!(!keys.contains(&"a_live/keep.webp".to_owned()), "{keys:?}");

    let exp_avatar: Option<String> =
        sqlx::query_scalar("SELECT avatar_object_key FROM actors WHERE id = $1")
            .bind(expired_actor)
            .fetch_one(&pool)
            .await
            .expect("query expired actor");
    assert!(exp_avatar.is_none());

    let banners: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT banner_object_key FROM actors WHERE id = ANY($1) ORDER BY username",
    )
    .bind(vec![expired_actor, live_actor, recent_actor])
    .fetch_all(&pool)
    .await
    .expect("query banners");
    assert_eq!(
        banners,
        vec![
            None,
            Some("a_live/banner.webp".to_owned()),
            Some("a_rec/banner.webp".to_owned())
        ]
    );

    let rec_avatar: Option<String> =
        sqlx::query_scalar("SELECT avatar_object_key FROM actors WHERE id = $1")
            .bind(recent_actor)
            .fetch_one(&pool)
            .await
            .expect("query recent actor");
    assert_eq!(rec_avatar.as_deref(), Some("a_rec/avatar.webp"));

    let remaining_keys: Vec<String> = sqlx::query_scalar("SELECT object_key FROM attachments")
        .fetch_all(&pool)
        .await
        .expect("query remaining attachments");
    assert_eq!(remaining_keys, vec!["a_live/keep.webp".to_owned()]);

    // Running again is a no-op
    let purged_again = media_cleanup::purge_deleted_media(&pool, &storage, 30)
        .await
        .expect("second purge succeeds");
    assert_eq!(purged_again, 0);
}
