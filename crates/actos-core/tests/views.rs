//! Integration tests for daily-rotating anonymous viewer keys in Redis.

use std::net::IpAddr;

use actos_core::views::{ViewCounter, Viewer};
use chrono::{NaiveDate, TimeZone, Utc};
use redis::AsyncTypedCommands;
use uuid::Uuid;

const REDIS_URL: &str = "redis://127.0.0.1:3102/";

#[allow(clippy::expect_used)]
fn make_pool() -> deadpool_redis::Pool {
    deadpool_redis::Config::from_url(REDIS_URL)
        .create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .expect("redis pool must be created (127.0.0.1:3102 should be running)")
}

#[tokio::test]
#[allow(clippy::expect_used)]
async fn anonymous_viewer_dedupes_across_utc_midnight() {
    let pool = make_pool();
    let prefix = format!("test-views:{}:", Uuid::new_v4());
    let counter = ViewCounter::new(pool.clone(), &prefix, "test-view-secret-daily-rotation");

    let ip: IpAddr = "198.51.100.42".parse().expect("valid ip");
    let viewer = Viewer::Anonymous {
        ip,
        user_agent: "ActosTest/1.0".to_owned(),
    };
    let post_id = 42_i64;
    let before_midnight = Utc
        .with_ymd_and_hms(2026, 12, 30, 23, 55, 0)
        .single()
        .expect("valid utc");
    let after_midnight = Utc
        .with_ymd_and_hms(2026, 12, 31, 0, 5, 0)
        .single()
        .expect("valid utc");
    let day_after_next = Utc
        .with_ymd_and_hms(2027, 1, 1, 0, 5, 0)
        .single()
        .expect("valid utc");

    let key_d1 = counter
        .viewer_key_for_day(
            &viewer,
            NaiveDate::from_ymd_opt(2026, 12, 30).expect("date"),
        )
        .expect("key");
    let key_d2 = counter
        .viewer_key_for_day(
            &viewer,
            NaiveDate::from_ymd_opt(2026, 12, 31).expect("date"),
        )
        .expect("key");
    assert_ne!(key_d1, key_d2);

    // First view right before midnight is counted.
    let first = counter
        .first_time_at(&viewer, &[('i', post_id)], before_midnight)
        .await
        .expect("first view");
    assert_eq!(first, vec![('i', post_id)]);

    // Same viewer right after UTC midnight checks yesterday's key and is deduped.
    let crossed = counter
        .first_time_at(&viewer, &[('i', post_id)], after_midnight)
        .await
        .expect("midnight view");
    assert!(
        crossed.is_empty(),
        "viewer must still count once across midnight"
    );

    // Different metric ('o') for the same viewer still counts once.
    let open = counter
        .first_time_at(&viewer, &[('o', post_id)], after_midnight)
        .await
        .expect("open view");
    assert_eq!(open, vec![('o', post_id)]);

    // A different anonymous viewer after midnight is counted independently.
    let other_viewer = Viewer::Anonymous {
        ip: "198.51.100.43".parse().expect("valid ip"),
        user_agent: "ActosTest/1.0".to_owned(),
    };
    let other = counter
        .first_time_at(&other_viewer, &[('i', post_id)], after_midnight)
        .await
        .expect("other viewer");
    assert_eq!(other, vec![('i', post_id)]);

    // On a later day where yesterday's key is gone, the viewer counts again.
    let later = counter
        .first_time_at(&viewer, &[('i', post_id)], day_after_next)
        .await
        .expect("later view");
    assert_eq!(later, vec![('i', post_id)]);

    // Verify today's key was stored (not yesterday's) when claiming on day_after_next.
    let key_d3 = counter
        .viewer_key_for_day(&viewer, NaiveDate::from_ymd_opt(2027, 1, 1).expect("date"))
        .expect("key");
    let mut conn = pool.get().await.expect("redis conn");
    let exists_d3 = conn
        .exists(format!("{prefix}view:i:{post_id}:{key_d3}"))
        .await
        .expect("exists");
    assert!(exists_d3);

    // Clean up keys created by this test.
    let keys = conn.keys(format!("{prefix}*")).await.expect("keys");
    if !keys.is_empty() {
        let _: usize = conn.del(keys).await.expect("del");
    }
}
