//! Request/response types for the legal document endpoints and error links.

use serde::{Deserialize, Serialize};

/// Current version identifier for the published legal documents.
pub const CURRENT_LEGAL_VERSION: &str = "2026-12-30";

/// Web and API URLs for a single legal document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LegalDocumentLink {
    pub url: String,
    pub api_url: String,
}

/// Map of all published legal documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LegalDocumentsMap {
    pub terms: LegalDocumentLink,
    pub privacy: LegalDocumentLink,
    pub cookies: LegalDocumentLink,
    pub rules: LegalDocumentLink,
}

/// Response body of `GET /legal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LegalIndexResponse {
    pub version: String,
    pub effective_date: String,
    pub documents: LegalDocumentsMap,
}

/// Response body of `GET /legal/{doc}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LegalDocumentResponse {
    pub document: String,
    pub version: String,
    pub effective_date: String,
    pub lang: String,
    pub url: String,
    pub content: String,
}

/// Legal links attached to RFC 9457 problem details for
/// `TERMS_ACCEPTANCE_REQUIRED` responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LegalProblemLinks {
    pub version: String,
    pub api_url: String,
    pub terms: String,
    pub privacy: String,
    pub cookies: String,
    pub rules: String,
}
