// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};

use askama::Template;
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use pdms_core::CoreError;

/// Errors from handlers. Internal details are logged, never shown.
#[derive(Debug)]
pub enum AppError {
    Core(CoreError),
    /// Not signed in: redirect to the login page.
    Login {
        return_to: String,
    },
    Csrf,
    RateLimited,
    BadRequest(String),
    Render(askama::Error),
}

impl From<CoreError> for AppError {
    fn from(e: CoreError) -> Self {
        AppError::Core(e)
    }
}

impl From<askama::Error> for AppError {
    fn from(e: askama::Error) -> Self {
        AppError::Render(e)
    }
}

impl From<pdms_audit::AuditError> for AppError {
    fn from(e: pdms_audit::AuditError) -> Self {
        AppError::Core(e.into())
    }
}

/// The organization name and theme version for error pages, which render
/// without the state. The branding cache updates them on every reload.
static BRANDING: LazyLock<RwLock<(String, String)>> = LazyLock::new(|| {
    RwLock::new((
        pdms_core::config::DEFAULT_ORG_NAME.to_owned(),
        String::new(),
    ))
});

pub(crate) fn set_branding(name: &str, theme_version: &str) {
    let mut current = BRANDING.write().unwrap_or_else(PoisonError::into_inner);
    if current.0 != name || current.1 != theme_version {
        name.clone_into(&mut current.0);
        theme_version.clone_into(&mut current.1);
    }
}

fn branding() -> (String, String) {
    BRANDING
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// What an error page needs to know about the request it answers, which it
/// renders without: the request ID, so the person can quote it to support
/// (it is in the server's log lines too), and their color scheme, once the
/// session is known.
#[derive(Debug, Default)]
pub(crate) struct RequestScope {
    request_id: Option<String>,
    color_scheme: Mutex<Option<String>>,
}

tokio::task_local! {
    static REQUEST: Arc<RequestScope>;
}

/// Run `f` (the rest of the request) with its scope set.
pub(crate) async fn with_request_scope<F: Future>(request_id: Option<String>, f: F) -> F::Output {
    let scope = Arc::new(RequestScope {
        request_id,
        color_scheme: Mutex::new(None),
    });
    REQUEST.scope(scope, f).await
}

/// Called once the signed-in person's session is loaded.
pub(crate) fn remember_color_scheme(scheme: &str) {
    let _ = REQUEST.try_with(|r| {
        *r.color_scheme
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(scheme.to_owned());
    });
}

/// The request ID, and the color scheme for `<html data-theme>`: the
/// person's own, or dark (the default, D-098) before anyone has signed in.
fn request_details() -> (Option<String>, String) {
    REQUEST
        .try_with(|r| {
            let scheme = r
                .color_scheme
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            (r.request_id.clone(), scheme)
        })
        .map(|(id, scheme)| {
            let scheme = scheme
                .filter(|s| matches!(s.as_str(), "dark" | "light" | "system"))
                .unwrap_or_else(|| "dark".to_owned());
            (id, scheme)
        })
        .unwrap_or_else(|_| (None, "dark".to_owned()))
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage<'a> {
    org_name: &'a str,
    theme_version: &'a str,
    status: u16,
    title: &'a str,
    message: &'a str,
    color_scheme: &'a str,
    request_id: Option<&'a str>,
}

pub fn error_page(status: StatusCode, title: &str, message: &str) -> Response {
    let (org_name, theme_version) = branding();
    let (request_id, color_scheme) = request_details();
    let page = ErrorPage {
        org_name: &org_name,
        theme_version: &theme_version,
        status: status.as_u16(),
        title,
        message,
        color_scheme: &color_scheme,
        request_id: request_id.as_deref(),
    };
    match page.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(_) => (status, title.to_owned()).into_response(),
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::Login { return_to } => {
                let target = format!(
                    "/login?next={}",
                    url::form_urlencoded::byte_serialize(return_to.as_bytes()).collect::<String>()
                );
                let mut res = Redirect::to(&target).into_response();
                res.headers_mut().insert(
                    "hx-redirect",
                    header::HeaderValue::from_str(&target)
                        .unwrap_or(header::HeaderValue::from_static("/login")),
                );
                res
            }
            AppError::Csrf => error_page(
                StatusCode::FORBIDDEN,
                "Request blocked",
                "The form was missing a valid security token, or came from another site. Reload the page and try again.",
            ),
            AppError::RateLimited => error_page(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many attempts",
                "Too many sign-in attempts from your network. Wait a minute and try again.",
            ),
            AppError::BadRequest(m) => error_page(StatusCode::BAD_REQUEST, "Bad request", &m),
            AppError::Render(e) => {
                tracing::error!(error = %e, "template rendering failed");
                error_page(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong",
                    "The error has been logged.",
                )
            }
            AppError::Core(e) => match e {
                CoreError::Unauthenticated => AppError::Login {
                    return_to: "/".into(),
                }
                .into_response(),
                CoreError::Forbidden(_) => error_page(
                    StatusCode::FORBIDDEN,
                    "Access denied",
                    "You do not have permission to do that. Ask an administrator if you need access.",
                ),
                CoreError::NotFound => error_page(
                    StatusCode::NOT_FOUND,
                    "Not found",
                    "That page or record does not exist.",
                ),
                CoreError::Validation(m) => {
                    error_page(StatusCode::UNPROCESSABLE_ENTITY, "Check your input", &m)
                }
                CoreError::Conflict(m) => {
                    error_page(StatusCode::CONFLICT, "Cannot complete that", &m)
                }
                CoreError::Unavailable(m) => error_page(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Temporarily unavailable",
                    &m,
                ),
                other => {
                    tracing::error!(error = %other, "request failed");
                    error_page(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Something went wrong",
                        "The error has been logged.",
                    )
                }
            },
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;

#[cfg(test)]
mod unavailable_tests {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    use super::*;

    #[test]
    fn unavailable_is_a_503_page() {
        let r =
            AppError::Core(CoreError::Unavailable("File storage is down".into())).into_response();
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
