//! Shrinks photos stored before lossy encoding and rotates named images; see
//! `actos_core::media_optimize`. Only reports unless `--apply` is given.
//!
//! ```text
//! docker exec actos_api actos-optimize-media [--apply] [--rotate <object_key>=<90|180|270>]...
//! ```
//!
//! Replaced originals are deleted: take a backup before `--apply`
//! (`docs/DEPLOYMENT.md` §6).

use std::process::ExitCode;

use actos_core::{
    Storage,
    config::Config,
    id::IdCodec,
    media_optimize::{self, Options},
};
use image::metadata::Orientation;
use sqlx::postgres::PgPoolOptions;

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();
    actos_api::telemetry::init();

    match run().await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            tracing::error!("media optimization failed: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<bool, Box<dyn std::error::Error>> {
    let options = parse(std::env::args().skip(1))?;
    let config = Config::from_env()?;
    let storage = Storage::new(&config.storage);
    let id_codec = IdCodec::new(&config.security.id_obfuscation_key)?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&config.database.url)
        .await?;

    let report = media_optimize::run(&pool, &storage, &id_codec, &options).await?;
    pool.close().await;
    println!("apply={} {report:?}", options.apply);
    Ok(report.failed == 0)
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--apply" => options.apply = true,
            "--rotate" => {
                let value = args.next().unwrap_or_default();
                let (key, angle) = value
                    .rsplit_once('=')
                    .ok_or("--rotate expects <object_key>=<90|180|270>")?;
                let turn = match angle {
                    "90" => Orientation::Rotate90,
                    "180" => Orientation::Rotate180,
                    "270" => Orientation::Rotate270,
                    _ => return Err(format!("invalid angle: {angle}")),
                };
                options.rotations.insert(key.to_owned(), turn);
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    Ok(options)
}
