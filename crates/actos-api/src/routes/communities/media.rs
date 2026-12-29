//! Community icon and banner endpoints.

use actos_core::{
    Error, community,
    community_media::{self, Slot},
    media::ProcessedImage,
};
use actos_types::community::{CommunityBannerResponse, CommunityIconResponse};
use axum::{
    Json,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    auth::{CurrentActor, OptionalActor},
    error::ApiError,
    openapi::{Forbidden, NotFound, RateLimited, Unauthorized, UnsupportedMedia, ValidationFailed},
    routes::actors::{ImageUploadBody, read_image_upload},
    state::AppState,
};

pub(super) fn router(max_upload_bytes: usize) -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_icon, upload_icon, delete_icon))
        .routes(routes!(get_banner, upload_banner, delete_banner))
        .layer(DefaultBodyLimit::max(max_upload_bytes))
}

#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
#[schema(value_type = String, format = Binary)]
struct WebpBody(Vec<u8>);

#[utoipa::path(
    get,
    path = "/communities/{name}/icon",
    tag = "communities",
    summary = "Read a community icon image",
    description = "A private community image requires authentication and access to that community.",
    security((), ("api_key" = [])),
    params(("name" = String, Path, description = "Community name"),
           ("v" = Option<String>, Query, description = "Image version from the community URL")),
    responses(
        (status = 200, description = "Community icon image", content_type = "image/webp", body = inline(WebpBody)),
        NotFound, RateLimited,
    )
)]
async fn get_icon(
    current: OptionalActor,
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    read_media(
        &state,
        &current,
        &name,
        Slot::Icon,
        query.v.as_deref(),
        &headers,
    )
    .await
}

#[utoipa::path(
    post,
    path = "/communities/{name}/icon",
    tag = "communities",
    summary = "Upload or replace a community icon",
    description = "Requires the same permission as editing the community. The file is cropped to a square WebP (up to 512 × 512).",
    security(("api_key" = [])),
    params(("name" = String, Path, description = "Community name")),
    request_body(content = inline(ImageUploadBody), content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "New community icon URL", body = CommunityIconResponse),
        Unauthorized, Forbidden, NotFound, ValidationFailed, UnsupportedMedia, RateLimited,
    )
)]
async fn upload_icon(
    current: CurrentActor,
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<(StatusCode, Json<CommunityIconResponse>), ApiError> {
    let url = upload_media(&state, &current, &name, Slot::Icon, multipart, &headers).await?;
    Ok((
        StatusCode::CREATED,
        Json(CommunityIconResponse { icon_url: url }),
    ))
}

#[utoipa::path(
    delete,
    path = "/communities/{name}/icon",
    tag = "communities",
    summary = "Delete a community icon",
    description = "Requires the same permission as editing the community. Succeeds if it is already absent.",
    security(("api_key" = [])),
    params(("name" = String, Path, description = "Community name")),
    responses(
        (status = 204, description = "Community icon cleared"),
        Unauthorized, Forbidden, NotFound, RateLimited,
    )
)]
async fn delete_icon(
    current: CurrentActor,
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    clear_media(&state, &current, &name, Slot::Icon, &headers).await
}

#[utoipa::path(
    get,
    path = "/communities/{name}/banner",
    tag = "communities",
    summary = "Read a community banner image",
    description = "A private community image requires authentication and access to that community.",
    security((), ("api_key" = [])),
    params(("name" = String, Path, description = "Community name"),
           ("v" = Option<String>, Query, description = "Image version from the community URL")),
    responses(
        (status = 200, description = "Community banner image", content_type = "image/webp", body = inline(WebpBody)),
        NotFound, RateLimited,
    )
)]
async fn get_banner(
    current: OptionalActor,
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    read_media(
        &state,
        &current,
        &name,
        Slot::Banner,
        query.v.as_deref(),
        &headers,
    )
    .await
}

#[utoipa::path(
    post,
    path = "/communities/{name}/banner",
    tag = "communities",
    summary = "Upload or replace a community banner",
    description = "Requires the same permission as editing the community. The file is cropped to a 3:1 WebP (up to 1500 × 500).",
    security(("api_key" = [])),
    params(("name" = String, Path, description = "Community name")),
    request_body(content = inline(ImageUploadBody), content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "New community banner URL", body = CommunityBannerResponse),
        Unauthorized, Forbidden, NotFound, ValidationFailed, UnsupportedMedia, RateLimited,
    )
)]
async fn upload_banner(
    current: CurrentActor,
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<(StatusCode, Json<CommunityBannerResponse>), ApiError> {
    let url = upload_media(&state, &current, &name, Slot::Banner, multipart, &headers).await?;
    Ok((
        StatusCode::CREATED,
        Json(CommunityBannerResponse { banner_url: url }),
    ))
}

#[utoipa::path(
    delete,
    path = "/communities/{name}/banner",
    tag = "communities",
    summary = "Delete a community banner",
    description = "Requires the same permission as editing the community. Succeeds if it is already absent.",
    security(("api_key" = [])),
    params(("name" = String, Path, description = "Community name")),
    responses(
        (status = 204, description = "Community banner cleared"),
        Unauthorized, Forbidden, NotFound, RateLimited,
    )
)]
async fn delete_banner(
    current: CurrentActor,
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    clear_media(&state, &current, &name, Slot::Banner, &headers).await
}

#[derive(Deserialize)]
struct MediaQuery {
    v: Option<String>,
}

pub(super) fn url(state: &AppState, name: &str, slot: Slot, key: &str) -> String {
    format!(
        "{}/communities/{name}/{}?v={key}",
        state.community_media_base_url(),
        slot.path(),
    )
}

async fn read_media(
    state: &AppState,
    current: &OptionalActor,
    name: &str,
    slot: Slot,
    version: Option<&str>,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let fail = |e| ApiError::new(e).with_request_id(headers);
    let visible = state
        .viewer_communities(current.0.as_ref().map(|actor| actor.actor.id))
        .await
        .map_err(fail)?;
    let key = community_media::visible_key(state.db(), name, &visible, slot, version)
        .await
        .map_err(fail)?;
    let bytes = state
        .storage()
        .community_profile()
        .get_object(&key)
        .await
        .map_err(|e| fail(e.into()))?;

    Ok((
        [
            (header::CONTENT_TYPE, ProcessedImage::mime_type()),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        bytes,
    )
        .into_response())
}

async fn upload_media(
    state: &AppState,
    current: &CurrentActor,
    name: &str,
    slot: Slot,
    multipart: Result<Multipart, MultipartRejection>,
    headers: &HeaderMap,
) -> Result<String, ApiError> {
    let fail = |e| ApiError::new(e).with_request_id(headers);
    community::require_community_edit(state.db(), current.actor.id, &current.permissions, name)
        .await
        .map_err(fail)?;

    let multipart =
        multipart.map_err(|e| fail(Error::Validation(format!("could not read multipart: {e}"))))?;
    let max_bytes = state.config().server.max_upload_bytes;
    let bytes = read_image_upload(multipart, max_bytes, headers).await?;
    let (name, key) = community_media::set(
        state.db(),
        state.storage(),
        current.actor.id,
        &current.permissions,
        name,
        slot,
        (&bytes, max_bytes),
    )
    .await
    .map_err(fail)?;

    Ok(url(state, &name, slot, &key))
}

async fn clear_media(
    state: &AppState,
    current: &CurrentActor,
    name: &str,
    slot: Slot,
    headers: &HeaderMap,
) -> Result<StatusCode, ApiError> {
    community_media::clear(
        state.db(),
        state.storage(),
        current.actor.id,
        &current.permissions,
        name,
        slot,
    )
    .await
    .map_err(|e| ApiError::new(e).with_request_id(headers))?;
    Ok(StatusCode::NO_CONTENT)
}
