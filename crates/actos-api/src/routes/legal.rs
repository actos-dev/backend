//! Public legal document endpoints (`GET /legal`, `GET /legal/{doc}`).
//!
//! Serves finalized Terms of Service, Privacy Policy, Cookie Policy, and
//! Community Rules embedded verbatim from `crates/actos-api/legal/*.txt`.

use actos_core::Error;
use actos_types::legal::{
    CURRENT_LEGAL_VERSION, LegalDocumentLink, LegalDocumentResponse, LegalDocumentsMap,
    LegalIndexResponse,
};
use axum::{
    Json,
    extract::{Path, Query},
    http::{HeaderMap, header},
};
use serde::Deserialize;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    error::ApiError,
    openapi::{NotFound, RateLimited, ValidationFailed},
    state::AppState,
};

const WEB_BASE_URL: &str = "https://actos.com.tr";

const TERMS_TR: &str = include_str!("../../legal/terms.tr.txt");
const TERMS_EN: &str = include_str!("../../legal/terms.en.txt");
const PRIVACY_TR: &str = include_str!("../../legal/privacy.tr.txt");
const PRIVACY_EN: &str = include_str!("../../legal/privacy.en.txt");
const COOKIES_TR: &str = include_str!("../../legal/cookies.tr.txt");
const COOKIES_EN: &str = include_str!("../../legal/cookies.en.txt");
const RULES_TR: &str = include_str!("../../legal/rules.tr.txt");
const RULES_EN: &str = include_str!("../../legal/rules.en.txt");

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(index))
        .routes(routes!(get_document))
}

#[derive(Debug, Deserialize)]
struct LegalQuery {
    lang: Option<String>,
}

fn doc_link(slug: &str) -> LegalDocumentLink {
    LegalDocumentLink {
        url: format!("{WEB_BASE_URL}/{slug}"),
        api_url: format!("/legal/{slug}"),
    }
}

fn parse_lang(raw: Option<&str>, headers: &HeaderMap) -> Result<&'static str, Error> {
    if let Some(lang) = raw {
        return match lang.trim().to_ascii_lowercase().as_str() {
            "tr" => Ok("tr"),
            "en" => Ok("en"),
            other => Err(Error::Validation(format!(
                "invalid lang: \"{other}\" (must be \"tr\" or \"en\")"
            ))),
        };
    }

    let primary = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(',').next())
        .and_then(|tag| tag.split(';').next())
        .map(|tag| tag.trim().to_ascii_lowercase());

    if primary.as_deref().is_some_and(|tag| tag.starts_with("tr")) {
        Ok("tr")
    } else {
        Ok("en")
    }
}

fn document_content(doc: &str, lang: &str) -> Option<&'static str> {
    match (doc, lang) {
        ("terms", "tr") => Some(TERMS_TR),
        ("terms", "en") => Some(TERMS_EN),
        ("privacy", "tr") => Some(PRIVACY_TR),
        ("privacy", "en") => Some(PRIVACY_EN),
        ("cookies", "tr") => Some(COOKIES_TR),
        ("cookies", "en") => Some(COOKIES_EN),
        ("rules", "tr") => Some(RULES_TR),
        ("rules", "en") => Some(RULES_EN),
        _ => None,
    }
}

/// `GET /legal` → `200`. Lists published legal documents and current version.
#[utoipa::path(
    get,
    path = "/legal",
    tag = "legal",
    summary = "List published legal documents and current version",
    description = "No authentication required. Returns the current legal version and links to Terms of Service, Privacy Policy, Cookie Policy, and Community Rules.",
    responses(
        (status = 200, description = "Legal document index", body = LegalIndexResponse),
        RateLimited,
    )
)]
async fn index() -> Json<LegalIndexResponse> {
    Json(LegalIndexResponse {
        version: CURRENT_LEGAL_VERSION.to_owned(),
        effective_date: CURRENT_LEGAL_VERSION.to_owned(),
        documents: LegalDocumentsMap {
            terms: doc_link("terms"),
            privacy: doc_link("privacy"),
            cookies: doc_link("cookies"),
            rules: doc_link("rules"),
        },
    })
}

/// `GET /legal/{doc}` → `200`. Returns the verbatim text of a legal document.
#[utoipa::path(
    get,
    path = "/legal/{doc}",
    tag = "legal",
    summary = "Read a published legal document",
    description = "No authentication required. Valid `doc` values: `terms`, `privacy`, `cookies`, `rules`. \
        If `?lang=` is omitted, selects `tr` when the primary `Accept-Language` tag starts with `tr`, otherwise `en`.",
    params(
        ("doc" = String, Path, description = "Document slug: `terms`, `privacy`, `cookies`, or `rules`"),
        ("lang" = Option<String>, Query, description = "Language code: `tr` or `en`"),
    ),
    responses(
        (status = 200, description = "Legal document text", body = LegalDocumentResponse),
        ValidationFailed,
        NotFound,
        RateLimited,
    )
)]
async fn get_document(
    Path(doc): Path<String>,
    Query(query): Query<LegalQuery>,
    headers: HeaderMap,
) -> Result<Json<LegalDocumentResponse>, ApiError> {
    let lang = parse_lang(query.lang.as_deref(), &headers)
        .map_err(|e| ApiError::new(e).with_request_id(&headers))?;

    let content = document_content(&doc, lang).ok_or_else(|| {
        ApiError::new(Error::NotFound("legal document")).with_request_id(&headers)
    })?;

    Ok(Json(LegalDocumentResponse {
        url: format!("{WEB_BASE_URL}/{doc}"),
        document: doc,
        version: CURRENT_LEGAL_VERSION.to_owned(),
        effective_date: CURRENT_LEGAL_VERSION.to_owned(),
        lang: lang.to_owned(),
        content: content.to_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn parse_lang_prefers_query_then_accept_language() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_static("tr-TR,tr;q=0.9,en;q=0.8"),
        );

        assert_eq!(parse_lang(Some("en"), &headers).ok(), Some("en"));
        assert_eq!(parse_lang(Some("TR"), &headers).ok(), Some("tr"));
        assert_eq!(parse_lang(None, &headers).ok(), Some("tr"));
        assert!(parse_lang(Some("de"), &headers).is_err());

        let mut en_headers = HeaderMap::new();
        en_headers.insert(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_static("en-US,en;q=0.9,tr;q=0.8"),
        );
        assert_eq!(parse_lang(None, &en_headers).ok(), Some("en"));
        assert_eq!(parse_lang(None, &HeaderMap::new()).ok(), Some("en"));
    }

    #[test]
    fn all_embedded_documents_are_non_empty() {
        for doc in ["terms", "privacy", "cookies", "rules"] {
            for lang in ["tr", "en"] {
                let text = document_content(doc, lang);
                assert!(text.is_some_and(|t| !t.trim().is_empty()), "{doc}.{lang}");
            }
        }
        assert!(document_content("unknown", "en").is_none());
    }

    #[test]
    fn embedded_documents_do_not_expose_internal_stack_details() {
        let forbidden = [
            "minio",
            "redis",
            "nginx",
            "admin_actions_log",
            "author_deleted",
            "flutter_secure_storage",
            "shared_preferences",
            "workmanager",
            "argon2",
            "sha-256",
            "storage access framework",
        ];

        for doc in ["terms", "privacy", "cookies", "rules"] {
            for lang in ["tr", "en"] {
                let text = document_content(doc, lang)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                assert!(!text.is_empty(), "{doc}.{lang} should be embedded");
                for token in forbidden {
                    assert!(
                        !text.contains(token),
                        "{doc}.{lang} should not expose internal detail `{token}`"
                    );
                }
            }
        }
    }
}
