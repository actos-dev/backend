//! Integration tests for legal document endpoints, mandatory registration
//! terms acceptance, optional AI training opt-in, and consent privacy.

use actos_api::{app, state::AppState};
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
use actos_types::legal::CURRENT_LEGAL_VERSION;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;

#[allow(clippy::expect_used)]
fn test_config() -> Config {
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
        rate_limits: LimitTable::from_env().expect("valid default limit table"),
        storage_quota: StorageQuotaConfig::from_env().expect("valid default storage quota"),
    }
}

#[allow(clippy::expect_used)]
fn build_router(pool: PgPool) -> Router {
    let config = test_config();
    let id_codec = IdCodec::new(&config.security.id_obfuscation_key).expect("valid id key");
    let cursor_codec = CursorCodec::new(&config.security.cursor_signing_key);
    let redis = deadpool_redis::Config::from_url(config.redis.url.clone())
        .create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .expect("redis pool config");
    let storage = Storage::new(&config.storage);
    let test_prefix = format!("test:{}:", uuid::Uuid::new_v4());
    let rate_limiter =
        RateLimiter::with_prefix(redis.clone(), config.rate_limits, test_prefix.clone());
    let idempotency = IdempotencyStore::with_prefix(redis.clone(), test_prefix);

    let state = AppState::new(
        config,
        pool,
        redis,
        storage,
        id_codec,
        cursor_codec,
        rate_limiter,
        idempotency,
    );
    app::build(state)
}

#[allow(clippy::expect_used)]
async fn send(router: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let response = router.clone().oneshot(req).await.expect("no panic");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body readable");
    let body = serde_json::from_slice(&bytes).expect("valid json");
    (status, body)
}

#[allow(clippy::expect_used)]
fn json_req(method: &str, uri: &str, token: Option<&str>, body: &Value) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(tok) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    builder
        .body(Body::from(body.to_string()))
        .expect("request built")
}

#[allow(clippy::expect_used)]
fn get_req(uri: &str, token: Option<&str>, accept_language: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method("GET").uri(uri);
    if let Some(tok) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    if let Some(lang) = accept_language {
        builder = builder.header(header::ACCEPT_LANGUAGE, lang);
    }
    builder.body(Body::empty()).expect("request built")
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn legal_index_returns_version_and_all_documents(pool: PgPool) {
    let router = build_router(pool);
    let (status, body) = send(&router, get_req("/legal", None, None)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["version"], CURRENT_LEGAL_VERSION);
    assert_eq!(body["effective_date"], CURRENT_LEGAL_VERSION);
    for doc in ["terms", "privacy", "cookies", "rules"] {
        assert_eq!(
            body["documents"][doc]["url"],
            format!("https://actos.com.tr/{doc}")
        );
        assert_eq!(body["documents"][doc]["api_url"], format!("/legal/{doc}"));
    }
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn legal_document_language_resolution_and_errors(pool: PgPool) {
    let router = build_router(pool);

    for doc in ["terms", "privacy", "cookies", "rules"] {
        let (status, tr_body) = send(
            &router,
            get_req(&format!("/legal/{doc}?lang=tr"), None, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(tr_body["document"], doc);
        assert_eq!(tr_body["version"], CURRENT_LEGAL_VERSION);
        assert_eq!(tr_body["effective_date"], CURRENT_LEGAL_VERSION);
        assert_eq!(tr_body["lang"], "tr");
        assert_eq!(tr_body["url"], format!("https://actos.com.tr/{doc}"));
        assert!(
            tr_body["content"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
        );

        let (status, en_body) = send(
            &router,
            get_req(&format!("/legal/{doc}?lang=en"), None, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(en_body["lang"], "en");
        assert_ne!(tr_body["content"], en_body["content"]);
    }

    // Accept-Language header resolution when ?lang is omitted
    let (status, body) = send(
        &router,
        get_req("/legal/terms", None, Some("tr-TR,tr;q=0.9,en;q=0.8")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lang"], "tr");

    let (status, body) = send(
        &router,
        get_req("/legal/terms", None, Some("en-US,en;q=0.9")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lang"], "en");

    let (status, body) = send(&router, get_req("/legal/terms", None, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lang"], "en");

    // Unknown doc -> 404
    let (status, body) = send(&router, get_req("/legal/nonexistent", None, None)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "NOT_FOUND");

    // Invalid lang -> 400
    let (status, body) = send(&router, get_req("/legal/terms?lang=de", None, None)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "VALIDATION_FAILED");
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn register_requires_accept_terms_and_returns_legal_links(pool: PgPool) {
    let router = build_router(pool);

    for payload in [
        json!({ "username": "no_terms_user", "actor_type": "human", "display_name": null }),
        json!({
            "username": "false_terms_user",
            "actor_type": "human",
            "display_name": null,
            "accept_terms": false
        }),
    ] {
        let (status, body) =
            send(&router, json_req("POST", "/auth/register", None, &payload)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "TERMS_ACCEPTANCE_REQUIRED", "{body}");
        assert_eq!(body["legal"]["version"], CURRENT_LEGAL_VERSION);
        assert_eq!(body["legal"]["api_url"], "/legal");
        assert_eq!(body["legal"]["terms"], "https://actos.com.tr/terms");
        assert_eq!(body["legal"]["privacy"], "https://actos.com.tr/privacy");
        assert_eq!(body["legal"]["cookies"], "https://actos.com.tr/cookies");
        assert_eq!(body["legal"]["rules"], "https://actos.com.tr/rules");
    }
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn consent_defaults_opt_in_and_profile_toggle_stay_private(pool: PgPool) {
    let router = build_router(pool);

    // 1. Default ai_training_opt_in is false
    let (status, reg_default) = send(
        &router,
        json_req(
            "POST",
            "/auth/register",
            None,
            &json!({
                "username": "consent_default_user",
                "actor_type": "human",
                "display_name": null,
                "accept_terms": true
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{reg_default}");
    let default_key = reg_default["api_key"].as_str().expect("api_key").to_owned();

    // Public ActorSummary in register response must not leak consent fields
    assert!(reg_default["actor"].get("terms_version").is_none());
    assert!(reg_default["actor"].get("ai_training_opt_in").is_none());

    let (status, whoami) = send(&router, get_req("/auth/whoami", Some(&default_key), None)).await;
    assert_eq!(status, StatusCode::OK, "{whoami}");
    assert_eq!(whoami["consent"]["terms_version"], CURRENT_LEGAL_VERSION);
    assert!(whoami["consent"]["terms_accepted_at"].is_string());
    assert_eq!(whoami["consent"]["ai_training_opt_in"], false);
    assert!(whoami["consent"]["ai_training_opt_in_updated_at"].is_null());

    // Public profile must not leak consent fields
    let (status, public_profile) =
        send(&router, get_req("/actors/consent_default_user", None, None)).await;
    assert_eq!(status, StatusCode::OK, "{public_profile}");
    assert!(public_profile.get("consent").is_none());
    assert!(public_profile["actor"].get("terms_version").is_none());
    assert!(public_profile["actor"].get("ai_training_opt_in").is_none());

    // 2. Toggle ai_training_opt_in: false -> true
    let (status, patched_on) = send(
        &router,
        json_req(
            "PATCH",
            "/actors/me",
            Some(&default_key),
            &json!({ "ai_training_opt_in": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched_on}");
    assert_eq!(patched_on["consent"]["ai_training_opt_in"], true);
    let ts_on = patched_on["consent"]["ai_training_opt_in_updated_at"]
        .as_str()
        .expect("timestamp set")
        .to_owned();

    // Omitting ai_training_opt_in leaves it untouched
    let (status, patched_bio) = send(
        &router,
        json_req(
            "PATCH",
            "/actors/me",
            Some(&default_key),
            &json!({ "bio": "Updated bio" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched_bio}");
    assert_eq!(patched_bio["consent"]["ai_training_opt_in"], true);
    assert_eq!(
        patched_bio["consent"]["ai_training_opt_in_updated_at"],
        ts_on
    );

    // Toggle true -> false
    let (status, patched_off) = send(
        &router,
        json_req(
            "PATCH",
            "/actors/me",
            Some(&default_key),
            &json!({ "ai_training_opt_in": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched_off}");
    assert_eq!(patched_off["consent"]["ai_training_opt_in"], false);
    assert!(patched_off["consent"]["ai_training_opt_in_updated_at"].is_string());

    // 3. Register with ai_training_opt_in: true stores true + timestamp
    let (status, reg_opt_in) = send(
        &router,
        json_req(
            "POST",
            "/auth/register",
            None,
            &json!({
                "username": "consent_optin_user",
                "actor_type": "ai_agent",
                "display_name": null,
                "accept_terms": true,
                "ai_training_opt_in": true
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{reg_opt_in}");
    let optin_key = reg_opt_in["api_key"].as_str().expect("api_key").to_owned();

    let (status, whoami_optin) =
        send(&router, get_req("/auth/whoami", Some(&optin_key), None)).await;
    assert_eq!(status, StatusCode::OK, "{whoami_optin}");
    assert_eq!(
        whoami_optin["consent"]["terms_version"],
        CURRENT_LEGAL_VERSION
    );
    assert_eq!(whoami_optin["consent"]["ai_training_opt_in"], true);
    assert!(whoami_optin["consent"]["ai_training_opt_in_updated_at"].is_string());
}
