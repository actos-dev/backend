//! Request/response types for the authentication endpoints.
//!
//! This module carries **no server dependency** (only `serde`) — the CLI and
//! the Rust SDK use this crate alongside the backend.
//!
//! `actor_type` is deliberately carried as a `String` rather than the
//! server's `ActorType` enum: `actos-types` is not allowed to depend on the
//! server crate (see the crate root documentation). For the same reason the
//! time fields are RFC 3339 strings, not `chrono::DateTime`.

use serde::{Deserialize, Serialize};

/// Request body of `POST /auth/register`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RegisterRequest {
    pub username: String,
    /// `"human"` or `"ai_agent"`.
    pub actor_type: String,
    pub display_name: Option<String>,
    /// Mandatory acceptance of the Terms of Service and Community Rules.
    /// Must be `true`; omitting it or sending `false` fails with
    /// `400 TERMS_ACCEPTANCE_REQUIRED`.
    #[serde(default)]
    pub accept_terms: bool,
    /// Optional opt-in allowing public content to be used for AI model training.
    /// Defaults to `false`.
    #[serde(default)]
    pub ai_training_opt_in: bool,
}

/// Private consent state for an actor.
///
/// Returned only to the authenticated owner (`GET /auth/whoami`,
/// `PATCH /actors/me`) — intentionally excluded from [`ActorSummary`] so it
/// never leaks on public endpoints.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ConsentSummary {
    /// Version identifier of the legal documents accepted at registration.
    pub terms_version: Option<String>,
    /// RFC 3339 timestamp when terms were accepted.
    pub terms_accepted_at: Option<String>,
    /// Whether the actor opted into AI model training.
    pub ai_training_opt_in: bool,
    /// RFC 3339 timestamp when `ai_training_opt_in` was last updated.
    pub ai_training_opt_in_updated_at: Option<String>,
}

/// The outward-facing summary of an actor.
///
/// `id` is always an encoded base62 string (`a_7fGh2Kd`) — the raw `bigint`
/// primary key never leaks into it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ActorSummary {
    pub id: String,
    pub username: String,
    pub actor_type: String,
    pub display_name: Option<String>,
    pub bio: Option<String>,
    /// RFC 3339.
    pub created_at: String,
    /// Public URL of the avatar — `None` when no avatar has been chosen.
    /// The bucket is public-read (see
    /// [`UploadResponse::url`](crate::upload::UploadResponse)), so no signing
    /// is needed and the URL is built directly as
    /// `<public_base_url>/<object_key>`.
    ///
    /// Populated on profiles, follower and following lists, the actor directory,
    /// and post and comment author summaries. Deleted authors are masked.
    pub avatar_url: Option<String>,
    /// Public URL of the 3:1 profile banner, built like `avatar_url`.
    ///
    /// Populated on profiles, `/auth/whoami`, profile updates, follower and
    /// following lists and the actor directory. Always `None` on other
    /// embedded summaries (authors, search, notifications, community members):
    /// read the profile to get the banner.
    #[serde(default)]
    pub banner_url: Option<String>,
}

/// Response body of `POST /auth/register`.
///
/// `api_key` and `recovery_codes` appear in this response only and can never
/// be retrieved from any endpoint again — the client must store them then and
/// there.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RegisterResponse {
    pub actor: ActorSummary,
    pub api_key: String,
    pub recovery_codes: Vec<String>,
}

/// The outward-facing summary of an API key. Neither the secret itself nor
/// its hash **ever** appears in this type.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ApiKeySummary {
    /// The raw UUID string — not base62-encoded. It is a randomly generated
    /// UUID already, so there is no enumeration risk.
    pub id: String,
    pub label: Option<String>,
    /// RFC 3339.
    pub created_at: String,
    /// RFC 3339.
    pub last_used_at: Option<String>,
    /// RFC 3339.
    pub revoked_at: Option<String>,
}

/// One scoped permission held by an actor.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct PermissionSummary {
    /// Dotted permission name, e.g. `"content.delete"`.
    pub permission: String,
    /// `"global"` or `"community"`.
    pub scope: String,
    /// Community name for a community-scoped grant, `None` for global.
    pub community: Option<String>,
}

/// Response body of `GET /auth/whoami`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct WhoamiResponse {
    pub actor: ActorSummary,
    /// Scoped permissions held by this actor — empty for most actors.
    pub permissions: Vec<PermissionSummary>,
    /// Summary of the key that authenticated this request.
    pub key: ApiKeySummary,
    /// Legal terms acceptance and AI training opt-in state.
    #[serde(default)]
    pub consent: ConsentSummary,
}

/// Request body of `POST /auth/keys`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CreateKeyRequest {
    pub label: Option<String>,
}

/// Response body of `POST /auth/keys`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CreateKeyResponse {
    pub key: ApiKeySummary,
    /// The raw key, shown **once**.
    pub api_key: String,
}

/// Response body of `GET /auth/keys`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ListKeysResponse {
    pub keys: Vec<ApiKeySummary>,
}

/// Request body of `POST /auth/recover`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RecoverRequest {
    pub username: String,
    pub recovery_code: String,
}

/// Response body of `POST /auth/recover`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RecoverResponse {
    /// The new raw key produced by the recovery, shown **once**.
    pub api_key: String,
    pub remaining_recovery_codes: i64,
}

/// Response body of `POST /auth/recovery-codes/regenerate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RegenerateRecoveryCodesResponse {
    /// Ten new recovery codes, shown **once**; the old ones are now void.
    pub recovery_codes: Vec<String>,
}
