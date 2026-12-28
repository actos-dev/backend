//! `POST /views`: clients report which posts their reader saw or opened.
//! The counting rules live in [`actos_core::views`].

use std::convert::Infallible;

use actos_core::{
    Error,
    id::Content as ContentIdKind,
    views::{Client, MAX_BATCH, Seen, Viewer},
};
use actos_types::views::ReportViewsRequest;
use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::{HeaderMap, StatusCode, header, request::Parts},
};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    auth::OptionalActor,
    error::ApiError,
    middleware::ratelimit::resolve_client_ip,
    openapi::{RateLimited, ValidationFailed},
    state::AppState,
};

/// Optional header naming the client, e.g. `mobile/1.2.0`.
pub const CLIENT_HEADER: &str = "x-actos-client";

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(report_views))
}

/// Where a request came from, as far as view counting is concerned.
pub(crate) struct Source {
    pub(crate) client: Client,
    ip: std::net::IpAddr,
    user_agent: String,
}

impl Source {
    pub(crate) fn viewer(&self, current: &OptionalActor) -> Viewer {
        match &current.0 {
            Some(actor) => Viewer::Actor {
                id: actor.actor.id,
                actor_type: actor.actor.actor_type,
            },
            None => Viewer::Anonymous {
                ip: self.ip,
                user_agent: self.user_agent.clone(),
            },
        }
    }
}

impl FromRequestParts<AppState> for Source {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let text = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());
        let user_agent = text(header::USER_AGENT.as_str());
        Ok(Self {
            client: Client::detect(text(CLIENT_HEADER), user_agent),
            ip: resolve_client_ip(
                &parts.extensions,
                &parts.headers,
                state.config().server.trusted_proxy_hops,
            ),
            user_agent: user_agent.unwrap_or_default().to_owned(),
        })
    }
}

/// `POST /views` → `204`.
#[utoipa::path(
    post,
    path = "/views",
    tag = "posts",
    summary = "Report which posts were seen or opened",
    description = "For clients with a screen. Report an **impression** when at least half of a \
        post's card was visible for one second, and an **open** when the post itself was shown. \
        Authentication is optional.\n\n\
        A viewer counts once per post and metric in 24 hours, and authors never count on their \
        own posts. The response is `204` whether or not anything was counted; unknown, deleted \
        and inaccessible posts are ignored.\n\n\
        `GET /posts/{id}` already counts an open for every client except those that send \
        `X-Actos-Client: web/...` or `mobile/...`, which must report opens here. Listing posts \
        never counts as an impression. The client type is used for analytics only.",
    params(
        ("X-Actos-Client" = Option<String>, Header,
            description = "Client type and version, e.g. `mobile/1.2.0`. Known types: `web`, \
                `mobile`, `cli`, `mcp`, `sdk`."),
    ),
    request_body = ReportViewsRequest,
    responses(
        (status = 204, description = "Report received"),
        ValidationFailed,
        RateLimited,
    )
)]
async fn report_views(
    current: OptionalActor,
    source: Source,
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ReportViewsRequest>,
) -> Result<StatusCode, ApiError> {
    let fail = |e: Error| ApiError::new(e).with_request_id(&headers);
    if body.impressions.len() > MAX_BATCH || body.opens.len() > MAX_BATCH {
        return Err(fail(Error::Validation(format!(
            "too many posts: at most {MAX_BATCH} per list"
        ))));
    }

    let decode = |ids: &[String]| {
        ids.iter()
            .filter_map(|id| state.id_codec().decode::<ContentIdKind>(id).ok())
            .collect()
    };
    let seen = Seen {
        impressions: decode(&body.impressions),
        opens: decode(&body.opens),
    };
    let communities = state
        .viewer_communities(current.0.as_ref().map(|actor| actor.actor.id))
        .await
        .map_err(fail)?;
    state
        .views()
        .record(
            state.db(),
            &source.viewer(&current),
            source.client,
            &seen,
            &communities,
        )
        .await
        .map_err(fail)?;
    Ok(StatusCode::NO_CONTENT)
}
