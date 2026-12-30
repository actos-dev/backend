//! `POST /posts`/`POST /posts/{id}/comments` multipart (image-carrying)
//! integration tests — REFACTOR.md §4: there is no standalone upload any
//! more, an image travels with the post or comment that carries it, in the
//! same `multipart/form-data` request, as a `payload` JSON part plus up to
//! 4 `files` parts.
//!
//! **Storage here is REAL, not the unreachable-address pattern used in
//! `posts_api.rs`/`comments_api.rs`.** `attachment::create_for_content`
//! (`actos_core::attachment`) calls `Storage::put_object` directly inside
//! the same transaction as the post/comment row — a successful multipart
//! creation genuinely depends on that call succeeding, and the quota test
//! below needs a real accumulated byte size to check a real limit against.
//! So, like `avatar_api.rs`, this file talks to the local MinIO from
//! `docker-compose.yml`, with the same `.env`-sourced-with-fallback pattern.
//!
//! Kurulum yardımcıları `tests/avatar_api.rs` ile aynı desen (gerçek
//! depolama, üretilen PNG'ler) + `tests/posts_api.rs` ile aynı desen (JSON
//! istek kurucuları, `register`) — ayrı bir entegrasyon test binary'si
//! olduğu için ikisi de burada tekrar tanımlanıyor.

use actos_core::{
    Config, Storage,
    config::{
        DatabaseConfig, LimitTable, RedisConfig, SecurityConfig, ServerConfig, StorageConfig,
        StorageQuotaConfig,
    },
    cursor::CursorCodec,
    id::IdCodec,
    idempotency::IdempotencyStore,
    ratelimit::RateLimiter,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use image::{ImageFormat, Rgb, RgbImage};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;

// --- Kurulum yardımcıları (bkz. `tests/avatar_api.rs`) --------------------

/// Same S3 variables `actos_core::config::StorageConfig::from_env` reads —
/// see `avatar_api.rs`'s identical helper for the full rationale (a REAL,
/// reachable storage backend is required here).
#[allow(clippy::expect_used)]
fn test_storage_config() -> StorageConfig {
    fn var(name: &str, default: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| default.to_owned())
    }

    StorageConfig {
        endpoint: var("S3_ENDPOINT", "http://127.0.0.1:3103"),
        region: var("S3_REGION", "us-east-1"),
        bucket: var("MINIO_BUCKET", "actos-media"),
        access_key: var("S3_ACCESS_KEY", "actos_minio"),
        secret_key: var("S3_SECRET_KEY", "actos_minio_dev_password"),
        public_base_url: var("S3_PUBLIC_BASE_URL", "http://127.0.0.1:3103/actos-media"),
    }
}

/// Like `posts_api.rs`'s `test_config`, but with a caller-supplied storage
/// quota — the quota test below needs a much smaller, exact number than the
/// production default (500 MB) to check a real limit without uploading
/// hundreds of megabytes.
#[allow(clippy::expect_used)]
fn test_config_with_quota(quota_bytes: i64) -> Config {
    Config {
        server: ServerConfig {
            addr: std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0)),
            request_timeout: std::time::Duration::from_secs(30),
            max_concurrent_requests: 512,
            max_body_bytes: 1024 * 1024,
            max_upload_bytes: 8 * 1024 * 1024,
            trusted_proxy_hops: 0,
            tag_cleanup_interval: std::time::Duration::ZERO,
            hot_score_interval: std::time::Duration::ZERO,
            moderation_job_interval: std::time::Duration::ZERO,
            media_purge_interval: std::time::Duration::ZERO,
            media_purge_retention_days: 30,
        },
        database: DatabaseConfig {
            url: String::new(),
            max_connections: 5,
            acquire_timeout: std::time::Duration::from_secs(5),
        },
        redis: RedisConfig {
            url: "redis://127.0.0.1:3102/0".to_owned(),
            pool_size: 4,
        },
        storage: test_storage_config(),
        security: SecurityConfig {
            id_obfuscation_key: "test-id-obfuscation-key-en-az-otuz-iki-karakter".to_owned(),
            cursor_signing_key: "test-cursor-signing-key-en-az-otuz-iki-karakter".to_owned(),
        },
        rate_limits: LimitTable::from_env().expect("varsayılan limit tablosu geçerli olmalı"),
        storage_quota: StorageQuotaConfig { bytes: quota_bytes },
    }
}

/// 500 MB — the production default (`StorageQuotaConfig::from_env`'s own
/// fallback), comfortably above anything this file's non-quota tests
/// upload.
#[allow(clippy::expect_used)]
fn test_config() -> Config {
    test_config_with_quota(500 * 1024 * 1024)
}

#[allow(clippy::expect_used)]
fn build_router_with_config(pool: PgPool, config: Config) -> Router {
    let id_codec = IdCodec::new(&config.security.id_obfuscation_key).expect("geçerli anahtar");
    let cursor_codec = CursorCodec::new(&config.security.cursor_signing_key);
    let redis = deadpool_redis::Config::from_url(config.redis.url.clone())
        .create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .expect("redis pool yapılandırması kurulabilmeli (ağ bağlantısı açmaz)");
    let storage = Storage::new(&config.storage);
    let test_prefix = format!("test:{}:", uuid::Uuid::new_v4());
    let rate_limiter =
        RateLimiter::with_prefix(redis.clone(), config.rate_limits, test_prefix.clone());
    let idempotency = IdempotencyStore::with_prefix(redis.clone(), test_prefix);

    let state = actos_api::state::AppState::new(
        config,
        pool,
        redis,
        storage,
        id_codec,
        cursor_codec,
        rate_limiter,
        idempotency,
    );
    actos_api::app::build(state)
}

#[allow(clippy::expect_used)]
fn build_router(pool: PgPool) -> Router {
    build_router_with_config(pool, test_config())
}

#[allow(clippy::expect_used)]
async fn send(router: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let response = router
        .clone()
        .oneshot(req)
        .await
        .expect("istek işlenirken panik olmamalı");
    let status = response.status();
    // 64 MiB: comfortably above this file's largest response body (a post
    // with 4 attachments) — `send` only reads the RESPONSE, requests are
    // built separately and are the ones that actually approach the size
    // limits under test.
    let bytes = to_bytes(response.into_body(), 64 * 1024 * 1024)
        .await
        .expect("gövde okunabilmeli");
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, body)
}

#[allow(clippy::expect_used)]
fn plain_json_req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("istek kurulabilmeli")
}

#[allow(clippy::expect_used)]
fn json_req(method: &str, uri: &str, token: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("istek kurulabilmeli")
}

/// Hand-builds a `multipart/form-data` body with one `payload` JSON part
/// plus zero or more `files` parts — the exact shape
/// `crate::routes::posts::extract_content_payload` parses. There is no
/// multipart *client* helper anywhere in this codebase to reuse (only the
/// server-side `axum::extract::Multipart`), same situation `avatar_api.rs`
/// is in.
#[allow(clippy::expect_used)]
fn multipart_content_req(
    method: &str,
    uri: &str,
    token: &str,
    payload: &Value,
    files: &[Vec<u8>],
) -> Request<Body> {
    const BOUNDARY: &str = "ActosContentAttachmentsTestBoundary9911";

    let mut body = Vec::new();

    body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"payload\"\r\n");
    body.extend_from_slice(b"Content-Type: application/json\r\n\r\n");
    body.extend_from_slice(payload.to_string().as_bytes());
    body.extend_from_slice(b"\r\n");

    for (i, file) in files.iter().enumerate() {
        body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"files\"; filename=\"{i}.png\"\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(b"Content-Type: image/png\r\n\r\n");
        body.extend_from_slice(file);
        body.extend_from_slice(b"\r\n");
    }

    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());

    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .expect("istek kurulabilmeli")
}

#[allow(clippy::expect_used)]
async fn register(router: &Router, username: &str) -> String {
    let (status, body) = send(
        router,
        plain_json_req(
            "POST",
            "/auth/register",
            json!({ "username": username, "actor_type": "human", "display_name": null, "accept_terms": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "kayıt başarısız oldu: {body}");
    body["api_key"].as_str().expect("api_key olmalı").to_owned()
}

// --- Görsel üretimi (bkz. `avatar_api.rs`) --------------------------------

/// A tiny, solid-color, valid PNG.
#[allow(clippy::expect_used)]
fn small_png() -> Vec<u8> {
    encode_png(&RgbImage::from_pixel(16, 16, Rgb([200, 120, 40])))
}

/// A distinctly different tiny PNG for tests that upload several files —
/// different dimensions AND a different color per `seed`, so each call
/// produces an image with a different encoded (and therefore normalized)
/// byte size and a different pixel content.
#[allow(clippy::expect_used)]
fn small_png_variant(seed: u8) -> Vec<u8> {
    let size = 16 + u32::from(seed);
    encode_png(&RgbImage::from_pixel(
        size,
        size,
        Rgb([40, 120, 200_u8.wrapping_add(seed)]),
    ))
}

#[allow(clippy::expect_used)]
fn encode_png(img: &RgbImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Png)
        .expect("PNG encode edilebilmeli");
    bytes
}

/// Not an image at all — used by the "failing file aborts everything" test.
fn not_an_image() -> Vec<u8> {
    b"this is definitely not an image, just plain text pretending to be one".to_vec()
}

/// Total number of live posts by an actor — used to prove a rejected
/// multipart creation wrote nothing at all, content row included.
#[allow(clippy::expect_used)]
async fn post_count(router: &Router, username: &str) -> usize {
    let (status, body) = send(
        router,
        Request::builder()
            .method("GET")
            .uri(format!("/actors/{username}/posts"))
            .body(Body::empty())
            .expect("istek kurulabilmeli"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["posts"]
        .as_array()
        .expect("posts bir dizi olmalı")
        .len()
}

// --- POST /posts: JSON (no images) — must keep working unchanged ---------

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn json_ile_olusturulan_post_gorselsiz_calismaya_devam_eder(pool: PgPool) {
    let router = build_router(pool);
    let api_key = register(&router, "ca_json_post").await;

    let (status, body) = send(
        &router,
        json_req(
            "POST",
            "/posts",
            &api_key,
            json!({ "title": "Düz metin post", "body": "Hiç görsel yok.", "tags": [] }),
        ),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        body["attachments"],
        json!([]),
        "görselsiz bir post boş bir attachments dizisi taşımalı: {body}"
    );
}

// --- POST /posts: multipart ------------------------------------------------

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn multipart_tek_gorselli_post_olusturulur(pool: PgPool) {
    let router = build_router(pool);
    let api_key = register(&router, "ca_bir_gorsel").await;

    let (status, body) = send(
        &router,
        multipart_content_req(
            "POST",
            "/posts",
            &api_key,
            &json!({ "title": "Tek görselli post", "body": "Bir resim ekliyorum.", "tags": [] }),
            &[small_png()],
        ),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED, "{body}");
    let attachments = body["attachments"].as_array().expect("{body}");
    assert_eq!(attachments.len(), 1, "{body}");
    assert!(
        attachments[0]["url"]
            .as_str()
            .is_some_and(|u| !u.is_empty()),
        "{body}"
    );
    assert!(attachments[0]["thumbnail_url"].as_str().is_some(), "{body}");
    assert_eq!(attachments[0]["mime_type"], "image/webp", "{body}");
    let post = body["id"].as_str().expect("post ID");
    let (status, feed) = send(&router, json_req("GET", "/feed", &api_key, Value::Null)).await;
    assert_eq!(status, StatusCode::OK, "{feed}");
    assert_eq!(feed["posts"][0]["id"], post);
    assert_eq!(feed["posts"][0]["attachments"], body["attachments"]);

    let (status, updated) = send(
        &router,
        json_req(
            "PATCH",
            &format!("/posts/{post}"),
            &api_key,
            json!({ "title": "Yeni başlık" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["attachments"], body["attachments"]);
    assert!(updated["body_html"].is_string());
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn multipart_dort_gorselli_post_olusturulur(pool: PgPool) {
    let router = build_router(pool);
    let api_key = register(&router, "ca_dort_gorsel").await;

    let files: Vec<Vec<u8>> = (0..4).map(small_png_variant).collect();

    let (status, body) = send(
        &router,
        multipart_content_req(
            "POST",
            "/posts",
            &api_key,
            &json!({ "title": "Dört görselli post", "body": "Dört resim ekliyorum.", "tags": [] }),
            &files,
        ),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED, "{body}");
    let attachments = body["attachments"].as_array().expect("{body}");
    assert_eq!(attachments.len(), 4, "{body}");

    // Her ek farklı bir object key almalı — bkz. `attachment::object_key_uret`.
    let urls: std::collections::BTreeSet<&str> = attachments
        .iter()
        .map(|a| a["url"].as_str().expect("{body}"))
        .collect();
    assert_eq!(urls.len(), 4, "her ek farklı bir url almalı: {body}");
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn bes_gorsel_reddedilir(pool: PgPool) {
    let router = build_router(pool);
    let username = "ca_bes_gorsel";
    let api_key = register(&router, username).await;

    let files: Vec<Vec<u8>> = (0..5).map(small_png_variant).collect();

    let (status, body) = send(
        &router,
        multipart_content_req(
            "POST",
            "/posts",
            &api_key,
            &json!({ "title": "Beş görselli post", "body": "Bu reddedilmeli.", "tags": [] }),
            &files,
        ),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "VALIDATION_FAILED", "{body}");
    assert_eq!(
        post_count(&router, username).await,
        0,
        "reddedilen istek hiçbir post yazmamalı"
    );
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn basarisiz_dosya_tum_olusturmayi_iptal_eder(pool: PgPool) {
    let router = build_router(pool);
    let username = "ca_basarisiz_dosya";
    let api_key = register(&router, username).await;

    // İlk dosya geçerli, ikincisi değil — `attachment::create_for_content`
    // TÜM dosyaları depolamaya hiç dokunmadan önce doğruluyor (bkz. o
    // fonksiyonun "All-or-nothing" bölümü), yani geçerli dosya bile
    // yüklenmemiş olmalı.
    let files = vec![small_png(), not_an_image()];

    let (status, body) = send(
        &router,
        multipart_content_req(
            "POST",
            "/posts",
            &api_key,
            &json!({ "title": "Kısmen bozuk post", "body": "Bu hiç oluşmamalı.", "tags": [] }),
            &files,
        ),
    )
    .await;

    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{body}");
    assert_eq!(body["code"], "UNSUPPORTED_MEDIA", "{body}");
    assert_eq!(
        post_count(&router, username).await,
        0,
        "başarısız bir dosya, geçerli dosyalar dahil, içerik satırının kendisini de iptal etmeli"
    );
}

// --- POST /posts/{id}/comments: multipart ----------------------------------

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn yorum_gorselle_olusturulur(pool: PgPool) {
    let router = build_router(pool);
    let api_key = register(&router, "ca_yorum_gorsel").await;

    let (status, body) = send(
        &router,
        json_req(
            "POST",
            "/posts",
            &api_key,
            json!({ "title": "Yorum alacak post", "body": "gövde", "tags": [] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let post_id = body["id"].as_str().expect("{body}").to_owned();

    let (status, body) = send(
        &router,
        multipart_content_req(
            "POST",
            &format!("/posts/{post_id}/comments"),
            &api_key,
            &json!({ "body": "Görsel taşıyan bir yorum." }),
            &[small_png()],
        ),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED, "{body}");
    let attachments = body["attachments"].as_array().expect("{body}");
    assert_eq!(attachments.len(), 1, "{body}");
    let comment_id = body["id"].as_str().expect("comment ID");
    let (status, tree) = send(
        &router,
        json_req(
            "GET",
            &format!("/posts/{post_id}/comments"),
            &api_key,
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tree}");
    assert_eq!(tree["comments"][0]["id"], comment_id);
    assert_eq!(tree["comments"][0]["attachments"], body["attachments"]);

    let (status, updated) = send(
        &router,
        json_req(
            "PATCH",
            &format!("/comments/{comment_id}"),
            &api_key,
            json!({ "body": "Yeni yorum." }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["attachments"], body["attachments"]);
    assert!(updated["body_html"].is_string());
}

// --- Depolama kotası --------------------------------------------------------

/// The quota sits between one small image's normalized size and four —
/// see the comment at its use site for the exact numbers.
#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn kota_asimi_yazmayi_reddeder(pool: PgPool) {
    // A quota generous enough for exactly one post's worth of one small
    // image (a 16x16 solid-color PNG normalizes to a 160-byte WebP,
    // measured empirically), but not for a second post's THREE more on top
    // of it (3 × 160 = 480) — 300 sits strictly between the two.
    let quota_bytes = 300;
    let router = build_router_with_config(pool, test_config_with_quota(quota_bytes));
    let username = "ca_kota_asan";
    let api_key = register(&router, username).await;

    let (status, first_body) = send(
        &router,
        multipart_content_req(
            "POST",
            "/posts",
            &api_key,
            &json!({ "title": "İlk post", "body": "gövde", "tags": [] }),
            &[small_png()],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "kotanın altındaki ilk yükleme kabul edilmeli: {first_body}"
    );

    let (status, second_body) = send(
        &router,
        multipart_content_req(
            "POST",
            "/posts",
            &api_key,
            &json!({ "title": "İkinci post", "body": "gövde", "tags": [] }),
            &[small_png(), small_png_variant(1), small_png_variant(2)],
        ),
    )
    .await;

    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "kotayı aşan yazma reddedilmeli: {second_body}"
    );
    assert_eq!(second_body["code"], "VALIDATION_FAILED", "{second_body}");
    assert!(
        second_body["detail"]
            .as_str()
            .is_some_and(|d| d.contains("quota")),
        "{second_body}"
    );
    assert_eq!(
        post_count(&router, username).await,
        1,
        "kotayı aşan ikinci istek hiçbir şey yazmamalı, ilk post duruyor olmalı"
    );
}

// --- PATCH /posts/{id} and /comments/{id}: editing images -----------------

fn attachment_ids(content: &Value) -> Vec<String> {
    content["attachments"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Creates a post with `count` images and returns the response body.
async fn post_with_images(router: &Router, token: &str, count: u8) -> Value {
    let files: Vec<Vec<u8>> = (0..count).map(small_png_variant).collect();
    let (status, body) = send(
        router,
        multipart_content_req(
            "POST",
            "/posts",
            token,
            &json!({ "title": "Görselli post", "body": "gövde", "tags": [] }),
            &files,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body
}

fn content_uri(kind: &str, content: &Value) -> String {
    format!("/{kind}/{}", content["id"].as_str().unwrap_or_default())
}

async fn get_json(router: &Router, uri: &str) -> Value {
    let (status, body) = send(
        router,
        plain_json_req("GET", uri, Value::Object(serde_json::Map::new())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[allow(clippy::expect_used)]
async fn removed_row_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM attachments WHERE removed_at IS NOT NULL")
        .fetch_one(pool)
        .await
        .expect("sayılabilmeli")
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn patch_post_adds_removes_and_replaces_images(pool: PgPool) {
    let db = pool.clone();
    let router = build_router(pool);
    let api_key = register(&router, "edit_images").await;
    let created = post_with_images(&router, &api_key, 1).await;
    let uri = content_uri("posts", &created);
    let original = attachment_ids(&created);

    // Add: the existing image stays first, the text is untouched.
    let (status, added) = send(
        &router,
        multipart_content_req(
            "PATCH",
            &uri,
            &api_key,
            &json!({}),
            &[small_png_variant(1), small_png_variant(2)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{added}");
    let after_add = attachment_ids(&added);
    assert_eq!(after_add.len(), 3, "{added}");
    assert_eq!(after_add[0], original[0]);
    assert_eq!(added["body"], "gövde");
    assert!(added["body_html"].as_str().is_some(), "{added}");
    assert!(!added["edited_at"].is_null(), "{added}");

    // Remove, through plain JSON.
    let (status, removed) = send(
        &router,
        json_req(
            "PATCH",
            &uri,
            &api_key,
            json!({ "remove_attachment_ids": [after_add[1], after_add[1]] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(
        attachment_ids(&removed),
        vec![after_add[0].clone(), after_add[2].clone()]
    );

    // Replace everything and edit the text in the same request.
    let (status, replaced) = send(
        &router,
        multipart_content_req(
            "PATCH",
            &uri,
            &api_key,
            &json!({ "body": "yeni **gövde**", "remove_attachment_ids": attachment_ids(&removed) }),
            &[small_png_variant(3)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    let after_replace = attachment_ids(&replaced);
    assert_eq!(after_replace.len(), 1, "{replaced}");
    assert!(!after_add.contains(&after_replace[0]), "{replaced}");
    assert!(
        replaced["body_html"]
            .as_str()
            .is_some_and(|html| html.contains("<strong>")),
        "{replaced}"
    );

    // Every read agrees, and removed rows wait for the purge.
    assert_eq!(
        attachment_ids(&get_json(&router, &uri).await),
        after_replace
    );
    let list = get_json(&router, "/actors/edit_images/posts").await;
    assert_eq!(attachment_ids(&list["posts"][0]), after_replace, "{list}");
    assert_eq!(removed_row_count(&db).await, 3);
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn patch_comment_edits_images_with_and_without_body(pool: PgPool) {
    let router = build_router(pool);
    let api_key = register(&router, "edit_comment_images").await;
    let post = post_with_images(&router, &api_key, 0).await;
    let (status, comment) = send(
        &router,
        json_req(
            "POST",
            &format!("{}/comments", content_uri("posts", &post)),
            &api_key,
            json!({ "body": "yorum" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{comment}");
    let uri = content_uri("comments", &comment);

    let (status, added) = send(
        &router,
        multipart_content_req("PATCH", &uri, &api_key, &json!({}), &[small_png()]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(added["body"], "yorum");
    assert_eq!(attachment_ids(&added).len(), 1, "{added}");
    assert!(!added["edited_at"].is_null(), "{added}");

    let (status, replaced) = send(
        &router,
        multipart_content_req(
            "PATCH",
            &uri,
            &api_key,
            &json!({ "body": "yeni yorum", "remove_attachment_ids": attachment_ids(&added) }),
            &[small_png_variant(4)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    assert_eq!(replaced["body"], "yeni yorum");
    assert_eq!(attachment_ids(&replaced).len(), 1, "{replaced}");
    assert_ne!(attachment_ids(&replaced), attachment_ids(&added));

    // A body-only JSON edit, the pre-existing shape, keeps the image.
    let (status, text_only) = send(
        &router,
        json_req("PATCH", &uri, &api_key, json!({ "body": "son hali" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text_only}");
    assert_eq!(attachment_ids(&text_only), attachment_ids(&replaced));

    let (status, removed) = send(
        &router,
        json_req(
            "PATCH",
            &uri,
            &api_key,
            json!({ "remove_attachment_ids": attachment_ids(&text_only) }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["attachments"], json!([]));

    for nothing in [json!({}), json!({ "remove_attachment_ids": [] })] {
        let (status, body) = send(&router, json_req("PATCH", &uri, &api_key, nothing)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn patch_enforces_the_image_limit_and_is_all_or_nothing(pool: PgPool) {
    let router = build_router(pool);
    let api_key = register(&router, "edit_limit").await;
    let created = post_with_images(&router, &api_key, 3).await;
    let uri = content_uri("posts", &created);
    let before = attachment_ids(&created);
    let five: Vec<Vec<u8>> = (0..5).map(small_png_variant).collect();

    for (payload, files, expected) in [
        // 3 kept + 2 new
        (
            json!({ "body": "olmamalı" }),
            five[..2].to_vec(),
            StatusCode::BAD_REQUEST,
        ),
        // 2 kept + 3 new: the removal must be rolled back too
        (
            json!({ "body": "olmamalı", "remove_attachment_ids": [before[0]] }),
            five[..3].to_vec(),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "remove_attachment_ids": before }),
            five.clone(),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "body": "olmamalı", "remove_attachment_ids": [before[0]] }),
            vec![not_an_image()],
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
    ] {
        let (status, body) = send(
            &router,
            multipart_content_req("PATCH", &uri, &api_key, &payload, &files),
        )
        .await;
        assert_eq!(status, expected, "{body}");
        let current = get_json(&router, &uri).await;
        assert_eq!(attachment_ids(&current), before, "{current}");
        assert_eq!(current["body"], "gövde", "{current}");
        assert!(current["edited_at"].is_null(), "{current}");
    }

    // Exactly at the limit, after removing all the old ones.
    let (status, body) = send(
        &router,
        multipart_content_req(
            "PATCH",
            &uri,
            &api_key,
            &json!({ "remove_attachment_ids": before }),
            &five[..4],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(attachment_ids(&body).len(), 4, "{body}");
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn concurrent_patches_cannot_exceed_the_image_limit(pool: PgPool) {
    let router = build_router(pool);
    let api_key = register(&router, "edit_race").await;
    let created = post_with_images(&router, &api_key, 3).await;
    let uri = content_uri("posts", &created);

    let request = |seed| {
        multipart_content_req(
            "PATCH",
            &uri,
            &api_key,
            &json!({}),
            &[small_png_variant(seed)],
        )
    };
    let (first, second) = tokio::join!(send(&router, request(5)), send(&router, request(6)));

    let mut statuses = [first.0, second.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::BAD_REQUEST]);
    assert_eq!(attachment_ids(&get_json(&router, &uri).await).len(), 4);
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn patch_images_requires_ownership_of_content_and_attachment(pool: PgPool) {
    let db = pool.clone();
    let router = build_router(pool);
    let owner = register(&router, "edit_owner").await;
    let stranger = register(&router, "edit_stranger").await;
    let mine = post_with_images(&router, &owner, 1).await;
    let theirs = post_with_images(&router, &stranger, 1).await;
    let uri = content_uri("posts", &mine);

    for (payload, files) in [
        (
            json!({ "remove_attachment_ids": attachment_ids(&mine) }),
            Vec::new(),
        ),
        (json!({}), vec![small_png()]),
    ] {
        let (status, body) = send(
            &router,
            multipart_content_req("PATCH", &uri, &stranger, &payload, &files),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }

    // Another content's attachment, a malformed id, and a mix of a valid and a
    // foreign id all fail as a whole.
    let foreign = attachment_ids(&theirs)[0].clone();
    for ids in [
        vec![foreign.clone()],
        vec!["f_nope".to_owned()],
        vec![attachment_ids(&mine)[0].clone(), foreign.clone()],
    ] {
        let (status, body) = send(
            &router,
            json_req(
                "PATCH",
                &uri,
                &owner,
                json!({ "remove_attachment_ids": ids }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
    assert_eq!(removed_row_count(&db).await, 0);

    // Removing twice: the second request is a 404.
    let remove = json!({ "remove_attachment_ids": attachment_ids(&mine) });
    let (status, body) = send(&router, json_req("PATCH", &uri, &owner, remove.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(&router, json_req("PATCH", &uri, &owner, remove)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn patch_accepts_images_above_the_default_body_limit(pool: PgPool) {
    let router = build_router(pool);
    let api_key = register(&router, "edit_large").await;
    let created = post_with_images(&router, &api_key, 0).await;

    // Noise does not compress: well over the 1 MiB app-wide limit.
    let mut seed = 7u32;
    let noise = RgbImage::from_fn(900, 900, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [r, g, b, _] = seed.to_be_bytes();
        Rgb([r, g, b])
    });
    let large = encode_png(&noise);
    assert!(large.len() > 1024 * 1024);

    let (status, body) = send(
        &router,
        multipart_content_req(
            "PATCH",
            &content_uri("posts", &created),
            &api_key,
            &json!({}),
            &[large],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(attachment_ids(&body).len(), 1, "{body}");
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn removed_images_count_against_quota_until_the_purge(pool: PgPool) {
    let db = pool.clone();
    let router = build_router(pool.clone());
    let api_key = register(&router, "edit_quota").await;
    let created = post_with_images(&router, &api_key, 1).await;
    let uri = content_uri("posts", &created);
    let used = created["attachments"][0]["byte_size"]
        .as_i64()
        .unwrap_or_default();

    // Room for what is stored now, not for one image more.
    let tight = build_router_with_config(pool.clone(), test_config_with_quota(used + 1));
    let replace = json!({ "remove_attachment_ids": attachment_ids(&created) });
    let (status, body) = send(
        &tight,
        multipart_content_req("PATCH", &uri, &api_key, &replace, &[small_png_variant(9)]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        attachment_ids(&get_json(&router, &uri).await),
        attachment_ids(&created)
    );

    let (status, body) = send(&router, json_req("PATCH", &uri, &api_key, replace)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let storage = Storage::new(&test_storage_config());
    let keys: Vec<String> = sqlx::query_scalar("SELECT object_key FROM attachments")
        .fetch_all(&db)
        .await
        .unwrap_or_default();
    assert_eq!(keys.len(), 1);

    // Inside the retention period nothing is purged.
    let purged = actos_core::media_cleanup::purge_deleted_media(&db, &storage, 30).await;
    assert_eq!(purged.ok(), Some(0));
    assert!(storage.get_object(&keys[0]).await.is_ok());

    let aged = sqlx::query("UPDATE attachments SET removed_at = now() - interval '31 days'")
        .execute(&db)
        .await;
    assert!(aged.is_ok());
    let purged = actos_core::media_cleanup::purge_deleted_media(&db, &storage, 30).await;
    assert_eq!(purged.ok(), Some(1));
    assert!(storage.get_object(&keys[0]).await.is_err());
    assert!(
        storage
            .get_object(&actos_core::attachment::thumbnail_key_for(&keys[0]))
            .await
            .is_err()
    );
    assert_eq!(removed_row_count(&db).await, 0);
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn community_ban_blocks_adding_images_by_edit(pool: PgPool) {
    let db = pool.clone();
    let router = build_router(pool);
    let api_key = register(&router, "edit_banned").await;
    let (status, community) = send(
        &router,
        json_req(
            "POST",
            "/communities",
            &api_key,
            json!({ "name": "gorsel_kulubu", "description": "test", "visibility": "public" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{community}");
    let (status, post) = send(
        &router,
        json_req(
            "POST",
            "/posts",
            &api_key,
            json!({ "title": "Toplulukta", "body": "x", "tags": [], "community": "gorsel_kulubu" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{post}");
    let banned = sqlx::query(
        "INSERT INTO bans (actor_id, banned_by, reason, community_id)
         SELECT c.actor_id, c.actor_id, 'test', c.community_id
         FROM contents c WHERE c.community_id IS NOT NULL",
    )
    .execute(&db)
    .await;
    assert!(banned.is_ok(), "{banned:?}");

    let (status, body) = send(
        &router,
        multipart_content_req(
            "PATCH",
            &content_uri("posts", &post),
            &api_key,
            &json!({}),
            &[small_png()],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}
