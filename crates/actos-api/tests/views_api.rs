//! `POST /views` and the opens counted by `GET /posts/{id}`.

use actos_api::{app, state::AppState};
use actos_core::{
    Config, Storage,
    auth::{self as core_auth, ActorType},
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
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;

// --- Kurulum yardımcıları (bkz. `tests/actors_api.rs` — aynı desen) -------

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
            // Testler router'ı doğrudan çağırıyor, periyodik iş hiç
            // başlatılmıyor; alan yalnızca `Config`'in parçası olduğu
            // için dolduruluyor.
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
        rate_limits: LimitTable::from_env().expect("varsayılan limit tablosu geçerli olmalı"),
        storage_quota: StorageQuotaConfig::from_env()
            .expect("varsayılan depolama kotası geçerli olmalı"),
    }
}

#[allow(clippy::expect_used)]
fn build_router(pool: PgPool) -> Router {
    let config = test_config();
    let id_codec = IdCodec::new(&config.security.id_obfuscation_key).expect("geçerli anahtar");
    let cursor_codec = CursorCodec::new(&config.security.cursor_signing_key);
    let redis = deadpool_redis::Config::from_url(config.redis.url.clone())
        .create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .expect("redis pool yapılandırması kurulabilmeli (ağ bağlantısı açmaz)");
    let storage = Storage::new(&config.storage);
    // Aynı benzersiz önek hem rate limiter hem idempotency deposu için:
    // ikisi de aynı gerçek Redis'i (`127.0.0.1:3102`) paylaşan paralel
    // testler arasında izolasyon istiyor (bkz. `actos_core::idempotency`
    // ve `actos_core::ratelimit` modüllerindeki "yalnızca testler için"
    // gerekçesi) — farklı anahtar isim uzayları (`rl:` / `idem:`) zaten
    // ayrık olduğu için aynı öneki paylaşmaları çakışmaya yol açmaz.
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
async fn send(router: &Router, req: Request<Body>) -> (StatusCode, Value, axum::http::HeaderMap) {
    let response = router
        .clone()
        .oneshot(req)
        .await
        .expect("istek işlenirken panik olmamalı");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("gövde okunabilmeli");
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, body, headers)
}

/// Kimliksiz JSON isteği — `PUT /contents/{id}/vote`'un 401 döndüğünü
/// doğrulayan test için.
#[allow(clippy::expect_used)]
fn json_req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("istek kurulabilmeli")
}

#[allow(clippy::expect_used)]
fn empty_req(method: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .expect("istek kurulabilmeli")
}

/// `auth_req` + JSON gövde — bkz. `tests/actors_api.rs`'teki aynı isimli
/// yardımcı üzerindeki yorum.
#[allow(clippy::expect_used)]
fn auth_json_req(method: &str, uri: &str, token: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("istek kurulabilmeli")
}

#[allow(clippy::expect_used)]
fn auth_req(method: &str, uri: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .expect("istek kurulabilmeli")
}

/// `/auth/register`'ın hız sınırını görmeden doğrudan domain katmanından
/// bir actor oluşturur, döner: `(actor_id, api_key)`.
#[allow(clippy::expect_used)]
async fn seed_actor(pool: &PgPool, username: &str) -> (i64, String) {
    let reg = core_auth::register(pool, username, ActorType::Human, None, true, false)
        .await
        .expect("fixture actor oluşturulabilmeli");
    (reg.actor.id, reg.api_key)
}

/// Bir post oluşturup dış id'sini döner.
#[allow(clippy::expect_used)]
async fn seed_post(router: &Router, api_key: &str, title: &str) -> String {
    let (status, body, _) = send(
        router,
        auth_json_req(
            "POST",
            "/posts",
            api_key,
            json!({ "title": title, "body": "gövde", "tags": [] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "post oluşturulamadı: {body}");
    body["id"].as_str().expect("post id").to_owned()
}

#[allow(clippy::expect_used)]
fn with(mut req: Request<Body>, name: &'static str, value: &str) -> Request<Body> {
    req.headers_mut()
        .insert(name, value.parse().expect("header"));
    req
}

/// Reads the counters without adding an open: `web` reports its own.
async fn counts(router: &Router, post: &str) -> (i64, i64) {
    let req = with(
        empty_req("GET", &format!("/posts/{post}")),
        "x-actos-client",
        "web/test",
    );
    let (_, body, _) = send(router, req).await;
    (
        body["impression_count"].as_i64().unwrap_or(-1),
        body["open_count"].as_i64().unwrap_or(-1),
    )
}

/// `GET /posts/{id}` counts in the background.
async fn opens_become(router: &Router, post: &str, expected: i64) {
    for _ in 0..100 {
        if counts(router, post).await.1 == expected {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(counts(router, post).await.1, expected);
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn a_viewer_counts_once_and_the_author_never(pool: PgPool) {
    let raw = pool.clone();
    let router = build_router(pool);
    let (_, author) = seed_actor(&raw, "view_author").await;
    let (_, reader) = seed_actor(&raw, "view_reader").await;
    let post = seed_post(&router, &author, "seen").await;
    let other = seed_post(&router, &author, "not seen").await;
    assert_eq!(counts(&router, &post).await, (0, 0));

    let report = json!({ "impressions": [post, post], "opens": [post] });
    for key in [&author, &reader, &reader] {
        let (status, _, _) = send(
            &router,
            auth_json_req("POST", "/views", key, report.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert_eq!(counts(&router, &post).await, (1, 1));

    for agent in ["browser-a", "browser-a", "browser-b"] {
        let req = with(
            json_req("POST", "/views", report.clone()),
            "user-agent",
            agent,
        );
        assert_eq!(send(&router, req).await.0, StatusCode::NO_CONTENT);
    }
    assert_eq!(counts(&router, &post).await, (3, 3));
    assert_eq!(counts(&router, &other).await, (0, 0));
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn reading_a_post_counts_except_for_clients_that_report(pool: PgPool) {
    let raw = pool.clone();
    let router = build_router(pool);
    let (_, author) = seed_actor(&raw, "open_author").await;
    let (_, reader) = seed_actor(&raw, "open_reader").await;
    let post = seed_post(&router, &author, "opened").await;
    let uri = format!("/posts/{post}");

    send(&router, auth_req("GET", &uri, &author)).await;
    send(&router, empty_req("HEAD", &uri)).await;
    for client in ["web/1", "mobile/1"] {
        send(
            &router,
            with(auth_req("GET", &uri, &reader), "x-actos-client", client),
        )
        .await;
    }
    // Lists never count, neither as impressions nor as opens.
    send(&router, auth_req("GET", "/feed", &reader)).await;
    send(
        &router,
        with(empty_req("GET", &uri), "user-agent", "actos-mcp/0.1.0"),
    )
    .await;
    opens_become(&router, &post, 1).await;
    send(&router, auth_req("GET", &uri, &reader)).await;
    opens_become(&router, &post, 2).await;
    assert_eq!(counts(&router, &post).await, (0, 2));

    let daily: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT client, viewer_kind, opens FROM post_view_daily ORDER BY client")
            .fetch_all(&raw)
            .await
            .unwrap_or_default();
    assert_eq!(
        daily,
        [
            ("mcp".to_owned(), "anonymous".to_owned(), 1),
            ("other".to_owned(), "human".to_owned(), 1),
        ]
    );
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn unknown_and_deleted_posts_are_ignored_and_batches_are_bounded(pool: PgPool) {
    let raw = pool.clone();
    let router = build_router(pool);
    let (_, author) = seed_actor(&raw, "batch_author").await;
    let live = seed_post(&router, &author, "live").await;
    let gone = seed_post(&router, &author, "gone").await;
    send(
        &router,
        auth_req("DELETE", &format!("/posts/{gone}"), &author),
    )
    .await;

    let body = json!({ "impressions": ["c_nope", "", gone, live] });
    let (status, _, _) = send(&router, json_req("POST", "/views", body)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(counts(&router, &live).await, (1, 0));
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM post_view_totals")
        .fetch_one(&raw)
        .await
        .unwrap_or(-1);
    assert_eq!(rows, 1);

    let (status, _, _) = send(&router, json_req("POST", "/views", json!({}))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let many = json!({ "opens": vec![live; 101] });
    let (status, _, _) = send(&router, json_req("POST", "/views", many)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
