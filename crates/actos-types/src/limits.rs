use serde::{Deserialize, Serialize};

/// Public validation and upload limits published by the backend as the single
/// source of truth for clients (`GET /limits`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LimitsResponse {
    pub tags: TagLimits,
    pub content: ContentLimits,
    pub profile: ProfileLimits,
    pub community: CommunityLimits,
    pub media: MediaLimits,
}

/// Tag validation limits (character lengths and count per post).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TagLimits {
    pub max_per_post: usize,
    pub min_length: usize,
    pub max_length: usize,
    pub pattern: String,
}

/// Post and comment text length limits (in Unicode scalar characters).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ContentLimits {
    pub title_max_length: usize,
    pub body_max_length: usize,
}

/// Account profile text and username validation limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ProfileLimits {
    pub username_min_length: usize,
    pub username_max_length: usize,
    pub username_pattern: String,
    pub display_name_max_length: usize,
    pub bio_max_length: usize,
}

/// Community creation and name validation limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CommunityLimits {
    pub name_min_length: usize,
    pub name_max_length: usize,
    pub name_pattern: String,
    pub description_max_length: usize,
    pub max_per_owner: usize,
}

/// Image upload limits and accepted MIME types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MediaLimits {
    pub max_images_per_content: usize,
    pub max_bytes_per_image: usize,
    pub allowed_image_types: Vec<String>,
    pub max_dimension_px: u32,
    pub max_pixels: u64,
}
