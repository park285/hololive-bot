use std::error::Error as StdError;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hololive_shared::httpclientmetrics;
use http::header::{ACCEPT, ACCEPT_LANGUAGE, AUTHORIZATION, COOKIE, ORIGIN, REFERER, USER_AGENT};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use reqwest::Url;
use serde_json::{Map, Value};
use thiserror::Error;

use super::secret::{self, Cookies, SecretError};
use super::wire::{self, DecodeError, Page};

#[cfg(test)]
mod tests;

const ENDPOINT: &str = "https://api.x.com/graphql/ES0Shq0LylCLddECXrsFFg/ProfileTimeline";
const WEB_BEARER: &str = "Bearer AAAAAAAAAAAAAAAAAAAAANRILgAAAAAAnNwIzUejRCOuH5E6I8xnZz4puTs%3D1Zv7ttfk8LF81IUq16cHjhLTvJu4FA33AGWWjCpTnA";
const SESSION_AUTH: &str = "OAuth2Session";
const CSRF_TOKEN: HeaderName = HeaderName::from_static("x-csrf-token");
const AUTH_TYPE: HeaderName = HeaderName::from_static("x-twitter-auth-type");
const BROWSER_HEADERS: [(HeaderName, &str); 13] = [
    (
        USER_AGENT,
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36",
    ),
    (
        HeaderName::from_static("sec-ch-ua"),
        r#""Google Chrome";v="159", "Not/A)Brand";v="8", "Chromium";v="159""#,
    ),
    (ACCEPT, "*/*"),
    (ACCEPT_LANGUAGE, "ko-KR,ko;q=0.9,en-US;q=0.8,en;q=0.7"),
    (ORIGIN, "https://x.com"),
    (REFERER, "https://x.com/"),
    (HeaderName::from_static("sec-ch-ua-mobile"), "?0"),
    (HeaderName::from_static("sec-ch-ua-platform"), "\"Windows\""),
    (HeaderName::from_static("sec-fetch-dest"), "empty"),
    (HeaderName::from_static("sec-fetch-mode"), "cors"),
    (HeaderName::from_static("sec-fetch-site"), "same-site"),
    (HeaderName::from_static("x-twitter-active-user"), "yes"),
    (HeaderName::from_static("x-twitter-client-language"), "ko"),
];
const BUDGET_REMAINING: HeaderName = HeaderName::from_static("x-rate-limit-remaining");
const BUDGET_RESET: HeaderName = HeaderName::from_static("x-rate-limit-reset");
const FIXED_VARIABLES: &str = r#"{"include_is_translatable":false,"include_community_tweet_relationship":false,"include_grok_analysis_button":true,"include_grok_translated_bio":false,"include_tweet_quick_promote_eligibility":false,"include_professional":false,"include_conversation_context":false,"skip_author_community_relationship":false,"include_is_member":false,"autoplay_enabled":true,"include_reply_device_follow":false,"include_unmention_info_override":false,"include_dm_muting":false,"include_can_pay":false,"include_community_analysis":false,"include_live_event_post_context":false,"include_sports_post_context":false,"is_member_target_user_id":"0"}"#;
const FEATURES: &str = r#"{"articles_api_enabled":true,"articles_preview_enabled":true,"birdwatch_consumption_enabled":false,"c9s_tweet_anatomy_moderator_badge_enabled":true,"continue_watching_consume_graphql":false,"grok_edit_with_grok_button_under_post_include_grok_image_annotation_in_graphql":false,"grok_ios_author_view_analyze_button_fetch_trends_enabled":false,"grok_ios_tweet_detail_followups_enabled":false,"grok_translations_community_note_auto_translation_is_enabled":true,"grok_translations_community_note_translation_is_enabled":true,"grok_translations_post_auto_translation_is_enabled":true,"ios_button_layout_fix_use_grok_annotations":false,"ios_home_timeline_external_status_injections_fetch_tweet_facepile_enabled":false,"ios_profile_dark_images_fetch_enabled":false,"ios_profile_redirect_enabled":true,"ios_tweet_detail_always_load_is_translatable":true,"ios_ui_nested_quote_tweet_preview_enabled":true,"media_upload_video_editor_edited_on_x_label_enabled":true,"photo_permalink_share_enabled":true,"ssp_ads_preroll_enabled":false,"subscriptions_advanced_commerce_api_for_super_follow_enabled":true,"subscriptions_claims_fetch_enabled":true,"subscriptions_feature_can_gift_premium":true,"super_follow_subscriptions_home_timeline_tab_enabled":false,"super_follow_user_subscription_enabled":true,"unified_cards_destination_url_params_enabled":true,"x_jetfuel_enable_frames_on_posts":true}"#;
const PAGE_POSTS: u8 = 20;
const HTTP1_ALPN: &[u8] = b"http/1.1";
const METRICS_CLIENT: &str = "x_timeline";
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY_BYTES: usize = 2 << 20;
const SESSION_CODES: [i64; 6] = [32, 64, 89, 215, 326, 353];
const RATE_LIMIT_CODE: i64 = 88;

type BoxError = Box<dyn StdError + Send + Sync>;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error(transparent)]
    Secret(#[from] SecretError),
    #[error("X timeline TLS trust roots are unavailable")]
    Tls(#[source] rustls::Error),
    #[error("X timeline HTTP client cannot be built")]
    Build(#[source] reqwest::Error),
    #[error("X timeline request cannot be encoded")]
    Request,
    #[error("X timeline request timed out")]
    Timeout,
    #[error("X timeline transport failed")]
    Transport(#[source] BoxError),
    #[error("X rejected the timeline session with HTTP {status} and codes {codes:?}")]
    Rejected { status: u16, codes: Vec<i64> },
    #[error("X rate limited the timeline session")]
    RateLimited { reset: Option<SystemTime> },
    #[error("X timeline answered HTTP {0}")]
    Status(u16),
    #[error("X timeline response exceeds {MAX_BODY_BYTES} bytes")]
    TooLarge,
    #[error(transparent)]
    Decode(#[from] DecodeError),
}

impl ClientError {
    pub fn label(&self) -> String {
        match self {
            Self::Secret(_) | Self::Tls(_) | Self::Build(_) | Self::Request => "client_setup",
            Self::Timeout => "timeout",
            Self::Transport(_) => "transport",
            Self::Rejected { .. } => "session_rejected",
            Self::RateLimited { .. } => "rate_limited",
            Self::Status(status) => return format!("upstream_http_{status}"),
            Self::TooLarge => "response_limit",
            Self::Decode(DecodeError::Json(_)) => "decode_json",
            Self::Decode(DecodeError::Missing(_)) => "timeline_missing",
            Self::Decode(DecodeError::Post(_)) => "decode_post",
        }
        .to_owned()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    pub remaining: Option<u32>,
    pub reset: Option<SystemTime>,
}

impl Budget {
    fn read(headers: &HeaderMap) -> Self {
        let number = |name: &HeaderName| -> Option<u64> {
            headers.get(name)?.to_str().ok()?.trim().parse().ok()
        };
        Self {
            remaining: number(&BUDGET_REMAINING)
                .map(|left| u32::try_from(left).unwrap_or(u32::MAX)),
            reset: number(&BUDGET_RESET)
                .and_then(|seconds| UNIX_EPOCH.checked_add(Duration::from_secs(seconds))),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fetched {
    pub page: Page,
    pub budget: Budget,
}

pub trait Timeline: Send + Sync {
    fn page(
        &self,
        user_id: &str,
        cursor: Option<&str>,
    ) -> impl Future<Output = Result<Fetched, ClientError>> + Send;
}

impl<T: Timeline> Timeline for Arc<T> {
    fn page(
        &self,
        user_id: &str,
        cursor: Option<&str>,
    ) -> impl Future<Output = Result<Fetched, ClientError>> + Send {
        T::page(self, user_id, cursor)
    }
}

fn settle(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
    user_id: &str,
) -> Result<Fetched, ClientError> {
    let budget = Budget::read(headers);
    match status {
        StatusCode::OK => {}
        StatusCode::TOO_MANY_REQUESTS => {
            return Err(ClientError::RateLimited {
                reset: budget.reset,
            });
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(ClientError::Rejected {
                status: status.as_u16(),
                codes: wire::error_codes(body),
            });
        }
        other => return Err(ClientError::Status(other.as_u16())),
    }
    match wire::decode(body, user_id) {
        Ok(page) => Ok(Fetched { page, budget }),
        Err(DecodeError::Missing(codes))
            if SESSION_CODES.iter().any(|code| codes.contains(code)) =>
        {
            Err(ClientError::Rejected {
                status: status.as_u16(),
                codes,
            })
        }
        Err(DecodeError::Missing(codes)) if codes.contains(&RATE_LIMIT_CODE) => {
            Err(ClientError::RateLimited {
                reset: budget.reset,
            })
        }
        Err(error) => Err(ClientError::Decode(error)),
    }
}

fn transport(error: reqwest::Error) -> ClientError {
    if error.is_timeout() {
        ClientError::Timeout
    } else {
        ClientError::Transport(Box::new(error.without_url()))
    }
}

pub struct Client {
    http: reqwest::Client,
    endpoint: Url,
    headers: HeaderMap,
    variables: Map<String, Value>,
    metrics: httpclientmetrics::Client,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Client")
            .field("endpoint", &self.endpoint.as_str())
            .finish_non_exhaustive()
    }
}

impl Client {
    pub fn open(path: &Path) -> Result<Self, ClientError> {
        let cookies = secret::read(path)?;
        let tls = hololive_shared::tls::platform_client_config().map_err(ClientError::Tls)?;
        let endpoint = Url::parse(ENDPOINT).map_err(|_| ClientError::Request)?;
        Self::new(cookies, tls, endpoint)
    }

    fn new(
        cookies: Cookies,
        mut tls: rustls::ClientConfig,
        endpoint: Url,
    ) -> Result<Self, ClientError> {
        tls.alpn_protocols = vec![HTTP1_ALPN.to_vec()];
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_idle_timeout(IDLE_TIMEOUT)
            .pool_max_idle_per_host(1)
            .build()
            .map_err(ClientError::Build)?;
        let mut headers: HeaderMap = BROWSER_HEADERS
            .into_iter()
            .map(|(name, value)| (name, HeaderValue::from_static(value)))
            .collect();
        headers.insert(AUTHORIZATION, HeaderValue::from_static(WEB_BEARER));
        headers.insert(AUTH_TYPE, HeaderValue::from_static(SESSION_AUTH));
        headers.insert(COOKIE, cookies.cookie);
        headers.insert(CSRF_TOKEN, cookies.csrf);
        Ok(Self {
            http,
            endpoint,
            headers,
            variables: serde_json::from_str(FIXED_VARIABLES).map_err(|_| ClientError::Request)?,
            metrics: httpclientmetrics::Client::instrument(METRICS_CLIENT),
        })
    }

    fn url(&self, user_id: &str, cursor: Option<&str>) -> Result<Url, ClientError> {
        let mut variables = self.variables.clone();
        variables.insert("rest_id".to_owned(), user_id.into());
        variables.insert("count".to_owned(), PAGE_POSTS.into());
        if let Some(cursor) = cursor {
            variables.insert("cursor".to_owned(), cursor.into());
        }
        let variables = serde_json::to_string(&variables).map_err(|_| ClientError::Request)?;
        let mut url = self.endpoint.clone();
        url.query_pairs_mut()
            .append_pair("variables", &variables)
            .append_pair("features", FEATURES);
        Ok(url)
    }

    async fn exchange(&self, url: Url, user_id: &str) -> Result<Fetched, ClientError> {
        let pending = self.http.get(url).headers(self.headers.clone()).send();
        let sent = async { pending.await.map(Response::from) };
        let response = self
            .metrics
            .send(&Method::GET, sent)
            .await
            .map_err(transport)?;
        let (parts, body) = response.into_parts();
        let body = match Limited::new(body, MAX_BODY_BYTES).collect().await {
            Ok(body) => body.to_bytes(),
            Err(error) if error.is::<LengthLimitError>() => return Err(ClientError::TooLarge),
            Err(error) => return Err(ClientError::Transport(error)),
        };
        settle(parts.status, &parts.headers, &body, user_id)
    }
}

impl Timeline for Client {
    async fn page(&self, user_id: &str, cursor: Option<&str>) -> Result<Fetched, ClientError> {
        let url = self.url(user_id, cursor)?;
        tokio::time::timeout(REQUEST_TIMEOUT, self.exchange(url, user_id))
            .await
            .unwrap_or(Err(ClientError::Timeout))
    }
}
