//! `actos_core::media_optimize` against a real bucket (the compose MinIO).

#![allow(clippy::expect_used)]

use std::io::Cursor;

use actos_core::{
    Storage,
    config::StorageConfig,
    id::IdCodec,
    media_optimize::{self, Options, Report},
};
use image::{ImageFormat, Rgb, RgbImage, metadata::Orientation};
use sqlx::PgPool;

fn storage() -> Storage {
    let var = |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.into());
    Storage::new(&StorageConfig {
        endpoint: var("S3_ENDPOINT", "http://127.0.0.1:3103"),
        region: "us-east-1".to_owned(),
        bucket: var("MINIO_BUCKET", "actos-media"),
        access_key: var("S3_ACCESS_KEY", "actos_minio"),
        secret_key: var("S3_SECRET_KEY", "actos_minio_dev_password"),
        public_base_url: "http://127.0.0.1:3103/actos-media".to_owned(),
    })
}

fn webp(image: &RgbImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::WebP).expect("encode");
    out.into_inner()
}

fn photo() -> Vec<u8> {
    let mut seed = 1u32;
    webp(&RgbImage::from_fn(400, 300, |x, y| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (seed >> 24) % 7;
        let v = |n: u32| u8::try_from((n + noise) % 256).expect("byte");
        Rgb([v(x / 3), v(y / 2), v((x + y) / 5)])
    }))
}

fn drawing() -> Vec<u8> {
    webp(&RgbImage::from_fn(400, 300, |x, y| {
        Rgb([if (x / 40 + y / 40) % 2 == 0 { 20 } else { 230 }; 3])
    }))
}

struct Fixture {
    pool: PgPool,
    storage: Storage,
    codec: IdCodec,
    actor: i64,
    prefix: String,
}

impl Fixture {
    async fn new(pool: PgPool, name: &str) -> Self {
        let actor = sqlx::query_scalar!(
            r#"INSERT INTO actors (username, actor_type) VALUES ($1, 'human'::actor_type) RETURNING id"#,
            name
        )
        .fetch_one(&pool)
        .await
        .expect("actor");
        Self {
            pool,
            storage: storage(),
            codec: IdCodec::new("test-id-obfuscation-key-en-az-otuz-iki-karakter").expect("key"),
            actor,
            prefix: format!("test-optimize/{name}-{}", std::process::id()),
        }
    }

    async fn put(&self, name: &str, bytes: &[u8]) -> String {
        let key = format!("{}/{name}.webp", self.prefix);
        for k in [key.clone(), actos_core::attachment::thumbnail_key_for(&key)] {
            self.storage
                .put_object(&k, bytes.to_vec(), "image/webp")
                .await
                .expect("put");
        }
        key
    }

    async fn attach(&self, name: &str, bytes: &[u8]) -> (i64, String) {
        let key = self.put(name, bytes).await;
        let post = actos_core::content::create_post(
            &self.pool,
            &self.storage,
            &self.codec,
            &actos_core::auth::ActorRecord {
                id: self.actor,
                username: "x".to_owned(),
                actor_type: actos_core::auth::ActorType::Human,
                display_name: None,
                bio: None,
                created_at: sqlx::query_scalar!(
                    "SELECT created_at FROM actors WHERE id = $1",
                    self.actor
                )
                .fetch_one(&self.pool)
                .await
                .expect("created_at"),
            },
            None,
            name,
            "body",
            &[],
            &[],
            0,
            i64::MAX,
            None,
        )
        .await
        .expect("post");
        let id = sqlx::query_scalar!(
            r#"
            INSERT INTO attachments
                (actor_id, content_id, object_key, byte_size, mime_type, width, height, checksum_sha256)
            VALUES ($1, $2, $3, $4, 'image/webp', 400, 300, repeat('0', 64))
            RETURNING id
            "#,
            self.actor,
            post.id,
            key,
            i64::try_from(bytes.len()).expect("size"),
        )
        .fetch_one(&self.pool)
        .await
        .expect("attachment");
        (id, key)
    }

    async fn run(&self, options: &Options) -> Report {
        media_optimize::run(&self.pool, &self.storage, &self.codec, options)
            .await
            .expect("run")
    }
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn replaces_photos_keeps_drawings_and_is_repeatable(pool: PgPool) {
    let f = Fixture::new(pool, "optimize_a").await;
    let (photo_id, photo_key) = f.attach("photo", &photo()).await;
    let (drawing_id, drawing_key) = f.attach("drawing", &drawing()).await;
    let avatar_key = f.put("avatar", &photo()).await;
    sqlx::query!(
        "UPDATE actors SET avatar_object_key = $2 WHERE id = $1",
        f.actor,
        avatar_key
    )
    .execute(&f.pool)
    .await
    .expect("avatar");
    let key_of = |id: i64| {
        let pool = f.pool.clone();
        async move {
            sqlx::query!(
                "SELECT object_key, byte_size, width, height, checksum_sha256 FROM attachments WHERE id = $1",
                id
            )
            .fetch_one(&pool)
            .await
            .expect("row")
        }
    };

    // Dry run: reports, changes nothing.
    let dry = f.run(&Options::default()).await;
    assert_eq!((dry.replaced, dry.kept, dry.failed), (2, 1, 0));
    assert_eq!(key_of(photo_id).await.object_key, photo_key);
    f.storage.get_object(&photo_key).await.expect("untouched");

    // An unknown rotation target stops the run before any change.
    let typo = Options {
        apply: true,
        rotations: [("nope.webp".to_owned(), Orientation::Rotate90)].into(),
    };
    media_optimize::run(&f.pool, &f.storage, &f.codec, &typo)
        .await
        .expect_err("unknown key");
    assert_eq!(key_of(photo_id).await.object_key, photo_key);

    let apply = Options {
        apply: true,
        rotations: [(photo_key.clone(), Orientation::Rotate270)].into(),
    };
    let done = f.run(&apply).await;
    assert_eq!((done.replaced, done.kept, done.failed), (2, 1, 0));
    assert!(done.bytes_after * 5 < done.bytes_before);

    let row = key_of(photo_id).await;
    assert_ne!(row.object_key, photo_key);
    assert_eq!((row.width, row.height), (Some(300), Some(400)));
    let stored = f.storage.get_object(&row.object_key).await.expect("new");
    assert_eq!(i64::try_from(stored.len()).expect("size"), row.byte_size);
    assert_ne!(row.checksum_sha256, "0".repeat(64));
    let thumb = actos_core::attachment::thumbnail_key_for(&row.object_key);
    f.storage.get_object(&thumb).await.expect("new thumbnail");
    f.storage
        .get_object(&photo_key)
        .await
        .expect_err("old gone");
    assert_eq!(key_of(drawing_id).await.object_key, drawing_key);

    let avatar = sqlx::query_scalar!(
        r#"SELECT avatar_object_key AS "k!" FROM actors WHERE id = $1"#,
        f.actor
    )
    .fetch_one(&f.pool)
    .await
    .expect("avatar");
    assert_ne!(avatar, avatar_key);

    let again = f
        .run(&Options {
            apply: true,
            ..Options::default()
        })
        .await;
    assert_eq!((again.replaced, again.kept, again.failed), (0, 3, 0));

    for key in [row.object_key, thumb, drawing_key.clone(), avatar] {
        f.storage.delete_object(&key).await.expect("cleanup");
    }
    for key in [drawing_key, avatar_key] {
        let thumb = actos_core::attachment::thumbnail_key_for(&key);
        f.storage.delete_object(&thumb).await.expect("cleanup");
    }
}

#[sqlx::test(migrator = "actos_core::db::MIGRATOR")]
async fn one_missing_object_does_not_stop_the_rest(pool: PgPool) {
    let f = Fixture::new(pool, "optimize_b").await;
    let (broken_id, broken_key) = f.attach("broken", &photo()).await;
    let (id, _) = f.attach("photo", &photo()).await;
    f.storage.delete_object(&broken_key).await.expect("delete");

    let report = f
        .run(&Options {
            apply: true,
            ..Options::default()
        })
        .await;
    assert_eq!((report.replaced, report.kept, report.failed), (1, 0, 1));
    let key = |id: i64| {
        sqlx::query_scalar!("SELECT object_key FROM attachments WHERE id = $1", id)
            .fetch_one(&f.pool)
    };
    assert_eq!(key(broken_id).await.expect("row"), broken_key);

    let new = key(id).await.expect("row");
    for k in [
        actos_core::attachment::thumbnail_key_for(&new),
        actos_core::attachment::thumbnail_key_for(&broken_key),
        new,
    ] {
        f.storage.delete_object(&k).await.expect("cleanup");
    }
}
