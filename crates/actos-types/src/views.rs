//! Post view reporting.

use serde::{Deserialize, Serialize};

/// Request body of `POST /views`. Each list takes at most 100 external post
/// ids (`c_...`); both may be omitted.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReportViewsRequest {
    /// Posts whose card was at least half visible for one second.
    #[serde(default)]
    pub impressions: Vec<String>,
    /// Posts that were opened.
    #[serde(default)]
    pub opens: Vec<String>,
}
