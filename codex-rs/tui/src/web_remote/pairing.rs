use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use axum::Json;
use axum::extract::Request;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::http::header;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use super::ServerContext;

pub(super) const PAIRING_LIFETIME: Duration = Duration::from_secs(120);
const PAIRING_ATTEMPTS: u8 = 5;

pub(super) struct Pairing {
    code: Mutex<Option<PairingCode>>,
    cookie_name: String,
    session_token: String,
}

struct PairingCode {
    value: String,
    expires: Instant,
    attempts_left: u8,
}

impl Pairing {
    pub(super) fn new(port: u16) -> Self {
        Self {
            code: Mutex::new(None),
            cookie_name: format!("codey_web_{port}"),
            session_token: URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>()),
        }
    }

    pub(super) fn issue_code(&self) -> String {
        let value = format!("{:08}", rand::random_range(0..100_000_000u32));
        *self.code.lock().unwrap() = Some(PairingCode {
            value: value.clone(),
            expires: Instant::now() + PAIRING_LIFETIME,
            attempts_left: PAIRING_ATTEMPTS,
        });
        value
    }

    fn redeem(&self, value: &str, now: Instant) -> Result<(), StatusCode> {
        let mut pending = self.code.lock().unwrap();
        let Some(code) = pending.as_mut().filter(|code| now < code.expires) else {
            *pending = None;
            return Err(StatusCode::GONE);
        };
        if value == code.value {
            *pending = None;
            return Ok(());
        }
        code.attempts_left -= 1;
        if code.attempts_left == 0 {
            *pending = None;
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        Err(StatusCode::UNAUTHORIZED)
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|header| header.to_str().ok())
            .flat_map(|header| header.split(';'))
            .filter_map(|cookie| cookie.trim().split_once('='))
            .any(|(name, value)| name == self.cookie_name && value == self.session_token)
    }
}

#[derive(Deserialize)]
pub(super) struct PairingRequest {
    code: String,
}

pub(super) async fn pair(
    State(ctx): State<ServerContext>,
    headers: HeaderMap,
    Json(request): Json<PairingRequest>,
) -> Response {
    let Some(pairing) = ctx.pairing.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(origin) = same_origin(&headers) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if ctx.shutdown.is_cancelled() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if let Err(status) = pairing.redeem(request.code.trim(), Instant::now()) {
        return status.into_response();
    }
    let secure = if origin.scheme_str() == Some("https") {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{}={}; Path=/; HttpOnly; SameSite=Strict{secure}",
        pairing.cookie_name, pairing.session_token,
    );
    (
        StatusCode::NO_CONTENT,
        [
            (header::SET_COOKIE, cookie.as_str()),
            (header::CACHE_CONTROL, "no-store"),
        ],
    )
        .into_response()
}

pub(super) async fn require_pairing(
    State(ctx): State<ServerContext>,
    request: Request,
    next: Next,
) -> Response {
    if ctx.shutdown.is_cancelled() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if ctx
        .pairing
        .as_ref()
        .is_some_and(|pairing| !pairing.authorized(request.headers()))
    {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::CACHE_CONTROL, "no-store")],
        )
            .into_response();
    }
    let browser_origin_required =
        ctx.pairing.is_some() && (request.method() != Method::GET || request.uri().path() == "/ws");
    if (browser_origin_required || request.headers().contains_key(header::ORIGIN))
        && same_origin(request.headers()).is_none()
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn same_origin(headers: &HeaderMap) -> Option<Uri> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let origin: Uri = headers.get(header::ORIGIN)?.to_str().ok()?.parse().ok()?;
    let authority = origin.authority()?;
    (matches!(origin.scheme_str(), Some("http" | "https"))
        && origin.path() == "/"
        && origin.query().is_none()
        && authority.as_str().eq_ignore_ascii_case(host))
    .then_some(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_code_expires_and_wrong_guesses_disable_it() {
        let pairing = Pairing::new(9000);
        let expired_code = pairing.issue_code();
        assert_eq!(
            pairing.redeem(&expired_code, Instant::now() + PAIRING_LIFETIME),
            Err(StatusCode::GONE)
        );

        let code = pairing.issue_code();
        for _ in 1..PAIRING_ATTEMPTS {
            assert_eq!(
                pairing.redeem("invalid", Instant::now()),
                Err(StatusCode::UNAUTHORIZED)
            );
        }
        assert_eq!(
            pairing.redeem("invalid", Instant::now()),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(pairing.redeem(&code, Instant::now()), Err(StatusCode::GONE));
    }
}
