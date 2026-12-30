//! Tests for `GET /limits` ensuring published values are cacheable and match
//! what backend validation actually enforces.

use actos_api::{app, state::AppState};
use actos_core::{
    Config, Storage, attachment,
    auth::{self as core_auth, ActorType},
    community,
    config::{
        DatabaseConfig, LimitTable, RedisConfig, SecurityConfig, ServerConfig, StorageConfig,
        StorageQuotaConfig,
    },
    cursor::CursorCodec,
    id::IdCodec,
    idempotency::IdempotencyStore,
    media,
    ratelimit::RateLimiter,
    text,
};
use actos_types::limits::LimitsResponse;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt as _;

#[allow(clippy::expect_used)]
fn test_config(max_upload_bytes: usize) -> Config {
    Config {
        server: ServerConfig {
            addr: std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0)),
            request_timeout: std::time::Duration::from_secs(30),
            max_concurrent_requests: 512,
            max_body_bytes: 1024 * 1024,
            max_upload_bytes,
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
        storage: StorageConfig {
            endpoint: "http://127.0.0.1:1".to_owned(),
            region: "us-east-1".to_owned(),
            bucket: "test-bucket".to_owned(),
            access_key: "test".to_owned(),
            secret_key: "test".to_owned(),
            public_base_url: "http://127.0.0.1:1/test-bucket".to_owned(),
        },
        security: SecurityConfig {
            id_obfuscation_key: "test-id-obfuscation-key-en-az-otuz-iki-karakter".to_owned(),
            cursor_signing_key: "test-cursor-signing-key-en-az-otuz-iki-karakter".to_owned(),
        },
        rate_limits: LimitTable::from_env().expect("valid rate limits"),
        storage_quota: StorageQuotaConfig::from_env().expect("valid storage quota"),
    }
}

#[allow(clippy::expect_used)]
fn build_router(pool: PgPool, max_upload_bytes: usize) -> Router {
    let config = test_config(max_upload_bytes);
    let id_codec = IdCodec::new(&config.security.id_obfuscation_key).expect("valid key");
    let cursor_codec = CursorCodec::new(&config.security.cursor_signing_key);
    let redis = deadpool_redis::Config::from_url(config.redis.url.clone())
        .create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .expect("redis pool config");
    let storage = Storage::new(&config.storage);
    let prefix = format!("test:{}:", uuid::Uuid::new_v4());
    let rate_limiter = RateLimiter::with_prefix(redis.clone(), config.rate_limits, prefix.clone());
    let idempotency = IdempotencyStore::with_prefix(redis.clone(), prefix);

    app::build(AppState::new(
        config,
        pool,
        redis,
        storage,
        id_codec,
        cursor_codec,
        rate_limiter,
        idempotency,
    ))
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
#[allow(clippy::expect_used)]
async fn limits_endpoint_is_public_cacheable_and_matches_enforced_validation(pool: PgPool) {
    // Use a non-default upload size to prove the value comes from config.
    let custom_max_upload = 5 * 1024 * 1024;
    let router = build_router(pool.clone(), custom_max_upload);

    let req = Request::builder()
        .method("GET")
        .uri("/limits")
        .body(Body::empty())
        .expect("request");
    let resp = router.clone().oneshot(req).await.expect("response");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("public, max-age=3600")
    );
    assert!(
        resp.headers().get("x-ratelimit-limit").is_none(),
        "GET /limits should be exempt from rate limiting"
    );

    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let limits: LimitsResponse = serde_json::from_slice(&bytes).expect("valid LimitsResponse JSON");

    // Verify tag rules match validation functions at exact boundaries.
    assert!(text::validate_tag_name(&"a".repeat(limits.tags.min_length)).is_ok());
    assert!(text::validate_tag_name(&"a".repeat(limits.tags.max_length)).is_ok());
    assert!(text::validate_tag_name(&"a".repeat(limits.tags.max_length + 1)).is_err());
    assert_eq!(
        limits.tags.pattern,
        format!("^[a-z0-9][a-z0-9-]{{0,{}}}$", limits.tags.max_length - 1)
    );

    // Verify content rules match validation functions at exact boundaries.
    assert!(text::validate_title(&"t".repeat(limits.content.title_max_length)).is_ok());
    assert!(text::validate_title(&"t".repeat(limits.content.title_max_length + 1)).is_err());
    assert!(text::validate_body(&"b".repeat(limits.content.body_max_length)).is_ok());
    assert!(text::validate_body(&"b".repeat(limits.content.body_max_length + 1)).is_err());

    // Verify profile rules match validation functions at exact boundaries.
    assert!(text::validate_username(&"u".repeat(limits.profile.username_min_length - 1)).is_err());
    assert!(text::validate_username(&"u".repeat(limits.profile.username_min_length)).is_ok());
    assert!(text::validate_username(&"u".repeat(limits.profile.username_max_length)).is_ok());
    assert!(text::validate_username(&"u".repeat(limits.profile.username_max_length + 1)).is_err());
    assert_eq!(
        limits.profile.username_pattern,
        format!(
            "^[a-z0-9_]{{{},{}}}$",
            limits.profile.username_min_length, limits.profile.username_max_length
        )
    );
    assert!(
        text::validate_display_name(&"d".repeat(limits.profile.display_name_max_length)).is_ok()
    );
    assert!(
        text::validate_display_name(&"d".repeat(limits.profile.display_name_max_length + 1))
            .is_err()
    );
    assert!(text::validate_bio(&"b".repeat(limits.profile.bio_max_length)).is_ok());
    assert!(text::validate_bio(&"b".repeat(limits.profile.bio_max_length + 1)).is_err());

    // Verify community rules match validation functions at exact boundaries.
    assert!(
        text::validate_community_name(&"c".repeat(limits.community.name_min_length - 1)).is_err()
    );
    assert!(text::validate_community_name(&"c".repeat(limits.community.name_min_length)).is_ok());
    assert!(text::validate_community_name(&"c".repeat(limits.community.name_max_length)).is_ok());
    assert!(
        text::validate_community_name(&"c".repeat(limits.community.name_max_length + 1)).is_err()
    );
    assert_eq!(
        limits.community.name_pattern,
        limits.profile.username_pattern
    );
    assert!(
        community::description_validation_error(
            &"x".repeat(limits.community.description_max_length)
        )
        .is_none()
    );
    assert!(
        community::description_validation_error(
            &"x".repeat(limits.community.description_max_length + 1)
        )
        .is_some()
    );
    assert_eq!(
        limits.community.max_per_owner,
        usize::try_from(community::MAX_COMMUNITIES_PER_OWNER).expect("positive")
    );

    // Verify media limits match config & constants.
    assert_eq!(
        limits.media.max_images_per_content,
        attachment::MAX_ATTACHMENTS_PER_CONTENT
    );
    assert_eq!(limits.media.max_bytes_per_image, custom_max_upload);
    assert_eq!(
        limits.media.allowed_image_types,
        media::ALLOWED_MIME_TYPES
            .iter()
            .map(|m| (*m).to_owned())
            .collect::<Vec<_>>()
    );
    assert_eq!(limits.media.max_dimension_px, media::MAX_DIMENSION);
    assert_eq!(limits.media.max_pixels, media::MAX_PIXELS);

    // Verify tags.max_per_post end-to-end against POST /posts.
    let reg = core_auth::register(&pool, "limits_tester", ActorType::Human, None, true, false)
        .await
        .expect("register");
    let max_tags: Vec<String> = (0..limits.tags.max_per_post)
        .map(|i| format!("tag{i}"))
        .collect();
    let too_many_tags: Vec<String> = (0..=limits.tags.max_per_post)
        .map(|i| format!("tag{i}"))
        .collect();

    let ok_req = Request::builder()
        .method("POST")
        .uri("/posts")
        .header(header::AUTHORIZATION, format!("Bearer {}", reg.api_key))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "title": "ok", "body": "body", "tags": max_tags }).to_string(),
        ))
        .expect("req");
    let ok_resp = router.clone().oneshot(ok_req).await.expect("resp");
    assert_eq!(ok_resp.status(), StatusCode::CREATED);

    let err_req = Request::builder()
        .method("POST")
        .uri("/posts")
        .header(header::AUTHORIZATION, format!("Bearer {}", reg.api_key))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "title": "too many", "body": "body", "tags": too_many_tags }).to_string(),
        ))
        .expect("req");
    let err_resp = router.oneshot(err_req).await.expect("resp");
    assert_eq!(err_resp.status(), StatusCode::BAD_REQUEST);
}
