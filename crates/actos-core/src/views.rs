//! Post view counts.
//!
//! - An **impression** is a post's card being seen in a list. Only clients
//!   can know that, so they report it; serving a list counts nothing.
//! - An **open** is the post itself being read.
//!
//! One viewer counts once per post and metric in [`DEDUPE_WINDOW_SECS`], and
//! an author never counts on their own post. Counts are raw: every viewer is
//! worth one, whatever client they use.
//!
//! ## What is remembered about a viewer
//!
//! Only a Redis key that expires with the window. Signed-in viewers are keyed
//! by actor id, anonymous ones by an HMAC of address and User-Agent keyed with
//! a secret rotated daily by UTC date, so the address itself is not stored and
//! keys from different days cannot be linked. Checks cover both today's and
//! yesterday's UTC date keys so deduplication stays exact across midnight.
//! Postgres holds totals, never viewers.
//!
//! Views are best effort: without Redis they are dropped, because counting
//! without deduplication would be worse than not counting.

use std::{collections::BTreeMap, net::IpAddr, time::Duration};

use chrono::{DateTime, NaiveDate, Utc};
use deadpool_redis::Pool;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use sqlx::PgPool;

use crate::{auth::ActorType, error::Result};

/// A viewer is counted again after this long.
pub const DEDUPE_WINDOW_SECS: u64 = 24 * 60 * 60;

/// Most post ids accepted per metric in one report.
pub const MAX_BATCH: usize = 100;

/// Which kind of client sent the view. Self-declared, so it is stored for
/// analytics and must never influence counting or ranking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Client {
    Web,
    Mobile,
    Cli,
    Mcp,
    Sdk,
    Other,
}

impl Client {
    /// `declared` is the `X-Actos-Client` header (`<type>/<version>`); the
    /// official SDKs are recognised by their `User-Agent` without it.
    #[must_use]
    pub fn detect(declared: Option<&str>, user_agent: Option<&str>) -> Self {
        if let Some(declared) = declared {
            let kind = declared.split('/').next().unwrap_or_default().trim();
            return match kind.to_ascii_lowercase().as_str() {
                "web" => Self::Web,
                "mobile" => Self::Mobile,
                "cli" => Self::Cli,
                "mcp" => Self::Mcp,
                "sdk" => Self::Sdk,
                _ => Self::Other,
            };
        }
        let agent = user_agent.unwrap_or_default();
        // The CLI is built on the Rust SDK and may carry both names.
        if agent.contains("actos-cli/") {
            Self::Cli
        } else if agent.contains("actos-mcp/") {
            Self::Mcp
        } else if ["node", "python", "kotlin", "rust", "dotnet"]
            .iter()
            .any(|sdk| agent.starts_with(&format!("actos-{sdk}/")))
        {
            Self::Sdk
        } else {
            Self::Other
        }
    }

    /// Apps with a screen report opens themselves. Their fetches may be
    /// server-side rendering, prefetching or cache refreshes.
    #[must_use]
    pub const fn reports_opens(self) -> bool {
        matches!(self, Self::Web | Self::Mobile)
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Mobile => "mobile",
            Self::Cli => "cli",
            Self::Mcp => "mcp",
            Self::Sdk => "sdk",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Viewer {
    Actor { id: i64, actor_type: ActorType },
    Anonymous { ip: IpAddr, user_agent: String },
}

impl Viewer {
    const fn kind(&self) -> &'static str {
        match self {
            Self::Actor {
                actor_type: ActorType::Human,
                ..
            } => "human",
            Self::Actor {
                actor_type: ActorType::AiAgent,
                ..
            } => "ai_agent",
            Self::Anonymous { .. } => "anonymous",
        }
    }
}

/// Post ids one viewer reported. Duplicates are harmless.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub impressions: Vec<i64>,
    pub opens: Vec<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub impressions: i64,
    pub opens: i64,
}

pub struct ViewCounter {
    redis: Pool,
    key_prefix: String,
    secret: Vec<u8>,
}

impl ViewCounter {
    /// `secret` keys the hash of anonymous viewers.
    #[must_use]
    pub fn new(redis: Pool, key_prefix: impl Into<String>, secret: &str) -> Self {
        Self {
            redis,
            key_prefix: key_prefix.into(),
            secret: secret.as_bytes().to_vec(),
        }
    }

    /// Records a community detail open and returns the current 15-minute count.
    /// The caller supplies a separate, non-persistent Redis pool.
    pub async fn community_online_count(
        &self,
        redis: &Pool,
        community_id: i64,
        viewer: &Viewer,
    ) -> Option<i64> {
        const WINDOW_MS: i64 = 15 * 60 * 1000;
        const TOUCH: &str = r#"
            local time = redis.call('TIME')
            local now = tonumber(time[1]) * 1000 + math.floor(tonumber(time[2]) / 1000)
            local window = tonumber(ARGV[2])
            redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now - window)
            redis.call('ZADD', KEYS[1], now, ARGV[1])
            redis.call('PEXPIRE', KEYS[1], window)
            return redis.call('ZCARD', KEYS[1])
        "#;

        let result = tokio::time::timeout(Duration::from_millis(100), async {
            let day = Utc::now().date_naive();
            let viewer = self.viewer_key_for_day(viewer, day)?;
            let day_secret = self.daily_secret(day)?;
            // Re-key even anonymous viewer hashes so community membership cannot
            // be correlated with a post view or an open in a different community.
            let mut mac = Hmac::<Sha256>::new_from_slice(&day_secret)?;
            mac.update(format!("community-online-v1\0{community_id}\0{viewer}").as_bytes());
            let member = hex::encode(mac.finalize().into_bytes());
            let mut conn = redis.get().await?;
            let count = redis::cmd("EVAL")
                .arg(TOUCH)
                .arg(1)
                .arg(format!(
                    "{}community-online:{community_id}",
                    self.key_prefix
                ))
                .arg(member)
                .arg(WINDOW_MS)
                .query_async::<i64>(&mut conn)
                .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(count)
        })
        .await;

        match result {
            Ok(Ok(count)) => Some(count),
            _ => None,
        }
    }

    /// Counts what `viewer` saw. Posts that do not exist, are deleted, are
    /// not visible to the viewer or are their own are skipped silently.
    ///
    /// # Errors
    /// Database error. Redis errors are logged and drop the views.
    pub async fn record(
        &self,
        pool: &PgPool,
        viewer: &Viewer,
        client: Client,
        seen: &Seen,
        viewer_communities: &[i64],
    ) -> Result<()> {
        let mut ids = [seen.impressions.as_slice(), &seen.opens].concat();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(());
        }

        let viewer_id = match viewer {
            Viewer::Actor { id, .. } => Some(*id),
            Viewer::Anonymous { .. } => None,
        };
        let countable = sqlx::query_scalar!(
            r#"
            SELECT id FROM contents
            WHERE id = ANY($1)
              AND content_type = 'post'::content_type
              AND deleted_at IS NULL
              AND actor_id IS DISTINCT FROM $2
              AND content_visible_to(community_id, $3::bigint[])
            "#,
            &ids,
            viewer_id,
            viewer_communities,
        )
        .fetch_all(pool)
        .await?;

        let mut candidates = Vec::new();
        for (metric, reported) in [('i', &seen.impressions), ('o', &seen.opens)] {
            for id in &countable {
                if reported.contains(id) {
                    candidates.push((metric, *id));
                }
            }
        }
        if candidates.is_empty() {
            return Ok(());
        }

        let new = match self.first_time(viewer, &candidates).await {
            Ok(new) => new,
            Err(err) => {
                tracing::warn!(error = %err, "views dropped: redis is unavailable");
                return Ok(());
            }
        };

        // Sorted, so concurrent reports lock rows in the same order.
        let mut counts: BTreeMap<i64, Counts> = BTreeMap::new();
        for (metric, id) in new {
            let entry = counts.entry(id).or_default();
            match metric {
                'i' => entry.impressions = 1,
                _ => entry.opens = 1,
            }
        }
        store(pool, &counts, client, viewer).await
    }

    /// Claims each candidate for this viewer and returns the ones that were
    /// not already claimed within the window.
    async fn first_time(
        &self,
        viewer: &Viewer,
        candidates: &[(char, i64)],
    ) -> std::result::Result<Vec<(char, i64)>, Box<dyn std::error::Error + Send + Sync>> {
        self.first_time_at(viewer, candidates, Utc::now()).await
    }

    /// Same as `first_time`, with an explicit UTC timestamp so midnight
    /// crossover behaviour can be tested deterministically.
    ///
    /// For anonymous viewers, both today's and yesterday's daily-keyed entries
    /// are checked atomically before claiming today's key.
    ///
    /// # Errors
    /// Returns a Redis or HMAC error if claiming fails.
    pub async fn first_time_at(
        &self,
        viewer: &Viewer,
        candidates: &[(char, i64)],
        now: DateTime<Utc>,
    ) -> std::result::Result<Vec<(char, i64)>, Box<dyn std::error::Error + Send + Sync>> {
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        const CLAIM_ANON: &str = r#"
            if redis.call('EXISTS', KEYS[1]) == 1 or redis.call('EXISTS', KEYS[2]) == 1 then
                return 0
            end
            redis.call('SET', KEYS[1], 1, 'NX', 'EX', ARGV[1])
            return 1
        "#;

        let mut conn = self.redis.get().await?;
        let mut pipe = redis::pipe();

        match viewer {
            Viewer::Actor { .. } => {
                let viewer_key = self.viewer_key_for_day(viewer, now.date_naive())?;
                for (metric, id) in candidates {
                    pipe.cmd("SET")
                        .arg(format!(
                            "{}view:{metric}:{id}:{viewer_key}",
                            self.key_prefix
                        ))
                        .arg(1)
                        .arg("NX")
                        .arg("EX")
                        .arg(DEDUPE_WINDOW_SECS);
                }
                let claimed: Vec<Option<String>> = pipe.query_async(&mut conn).await?;
                Ok(candidates
                    .iter()
                    .zip(claimed)
                    .filter_map(|(candidate, claimed)| claimed.map(|_| *candidate))
                    .collect())
            }
            Viewer::Anonymous { .. } => {
                let today = now.date_naive();
                let yesterday = today.pred_opt().unwrap_or(today);
                let today_key = self.viewer_key_for_day(viewer, today)?;
                let yesterday_key = self.viewer_key_for_day(viewer, yesterday)?;
                for (metric, id) in candidates {
                    pipe.cmd("EVAL")
                        .arg(CLAIM_ANON)
                        .arg(2)
                        .arg(format!("{}view:{metric}:{id}:{today_key}", self.key_prefix))
                        .arg(format!(
                            "{}view:{metric}:{id}:{yesterday_key}",
                            self.key_prefix
                        ))
                        .arg(DEDUPE_WINDOW_SECS);
                }
                let claimed: Vec<i64> = pipe.query_async(&mut conn).await?;
                Ok(candidates
                    .iter()
                    .zip(claimed)
                    .filter_map(|(candidate, claimed)| (claimed == 1).then_some(*candidate))
                    .collect())
            }
        }
    }

    fn daily_secret(
        &self,
        day: NaiveDate,
    ) -> std::result::Result<[u8; 32], hmac::digest::InvalidLength> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret)?;
        mac.update(format!("view-daily-key-v1\0{}", day.format("%Y-%m-%d")).as_bytes());
        Ok(mac.finalize().into_bytes().into())
    }

    /// Computes the Redis viewer identifier for a given UTC date.
    ///
    /// Anonymous viewer hashes use a secret derived from the configured secret
    /// and `day`, so the same IP and User-Agent produce distinct keys across
    /// UTC dates.
    ///
    /// # Errors
    /// Returns an error if HMAC initialization fails.
    pub fn viewer_key_for_day(
        &self,
        viewer: &Viewer,
        day: NaiveDate,
    ) -> std::result::Result<String, hmac::digest::InvalidLength> {
        match viewer {
            Viewer::Actor { id, .. } => Ok(format!("a{id}")),
            Viewer::Anonymous { ip, user_agent } => {
                let day_secret = self.daily_secret(day)?;
                let mut mac = Hmac::<Sha256>::new_from_slice(&day_secret)?;
                mac.update(format!("view-v1\0{ip}\0{user_agent}").as_bytes());
                Ok(format!("x{}", hex::encode(mac.finalize().into_bytes())))
            }
        }
    }
}

async fn store(
    pool: &PgPool,
    counts: &BTreeMap<i64, Counts>,
    client: Client,
    viewer: &Viewer,
) -> Result<()> {
    if counts.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = counts.keys().copied().collect();
    let impressions: Vec<i64> = counts.values().map(|c| c.impressions).collect();
    let opens: Vec<i64> = counts.values().map(|c| c.opens).collect();

    let mut tx = pool.begin().await?;
    sqlx::query!(
        r#"
        INSERT INTO post_view_totals AS t (content_id, impressions, opens)
        SELECT * FROM unnest($1::bigint[], $2::bigint[], $3::bigint[])
        ON CONFLICT (content_id) DO UPDATE
        SET impressions = t.impressions + excluded.impressions,
            opens = t.opens + excluded.opens
        "#,
        &ids,
        &impressions,
        &opens,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"
        INSERT INTO post_view_daily AS d
            (content_id, day, client, viewer_kind, impressions, opens)
        SELECT id, (now() AT TIME ZONE 'UTC')::date, $4, $5, i, o
        FROM unnest($1::bigint[], $2::bigint[], $3::bigint[]) AS v (id, i, o)
        ON CONFLICT (content_id, day, client, viewer_kind) DO UPDATE
        SET impressions = d.impressions + excluded.impressions,
            opens = d.opens + excluded.opens
        "#,
        &ids,
        &impressions,
        &opens,
        client.as_str(),
        viewer.kind(),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Totals for the given posts. Posts nobody has seen are absent.
///
/// # Errors
/// Database error.
pub async fn totals_for(pool: &PgPool, content_ids: &[i64]) -> Result<Vec<(i64, Counts)>> {
    if content_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query!(
        "SELECT content_id, impressions, opens FROM post_view_totals WHERE content_id = ANY($1)",
        content_ids,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.content_id,
                Counts {
                    impressions: r.impressions,
                    opens: r.opens,
                },
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_viewer_key_rotates_daily_utc() {
        let pool = deadpool_redis::Config::from_url("redis://127.0.0.1:1/")
            .create_pool(Some(deadpool_redis::Runtime::Tokio1))
            .expect("pool config");
        let counter = ViewCounter::new(pool, "test:", "fixed-base-secret");
        let viewer = Viewer::Anonymous {
            ip: "203.0.113.7".parse().expect("valid ip"),
            user_agent: "Mozilla/5.0 TestBrowser".to_owned(),
        };
        let day1 = NaiveDate::from_ymd_opt(2026, 12, 30).expect("valid date");
        let day2 = NaiveDate::from_ymd_opt(2026, 12, 31).expect("valid date");

        let key_day1_a = counter.viewer_key_for_day(&viewer, day1).expect("key");
        let key_day1_b = counter.viewer_key_for_day(&viewer, day1).expect("key");
        let key_day2 = counter.viewer_key_for_day(&viewer, day2).expect("key");

        assert_eq!(key_day1_a, key_day1_b);
        assert_ne!(key_day1_a, key_day2);
        assert!(key_day1_a.starts_with('x'));
        assert!(key_day2.starts_with('x'));
    }

    #[test]
    fn client_is_detected_from_header_then_user_agent() {
        for (header, agent, expected) in [
            (Some("web/1.2.0"), None, Client::Web),
            (Some("Mobile/1"), Some("actos-node/1"), Client::Mobile),
            (Some("toaster"), Some("actos-node/1"), Client::Other),
            (None, Some("actos-python/0.4.0"), Client::Sdk),
            (None, Some("actos-rust/0.3.0 actos-cli/0.3.1"), Client::Cli),
            (None, Some("actos-mcp/0.1.0"), Client::Mcp),
            (None, Some("curl/8"), Client::Other),
            (None, None, Client::Other),
        ] {
            assert_eq!(
                Client::detect(header, agent),
                expected,
                "{header:?} {agent:?}"
            );
        }
    }
}
