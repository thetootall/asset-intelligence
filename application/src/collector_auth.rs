//! Shared workload authentication for collector transports. Never logs assertions or tokens.
use anyhow::{ensure, Context, Result};
use reqwest::Client;
use serde_json::Value;
use std::{
    collections::HashMap,
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

type Key = (String, String, String);
type Entry = Arc<Mutex<Option<Token>>>;
#[derive(Clone)]
pub struct Token {
    pub value: String,
    pub expires: Instant,
}
#[derive(Clone, Default)]
pub struct TokenCache(Arc<Mutex<HashMap<Key, Entry>>>);
impl TokenCache {
    pub async fn acquire<F, Fut>(
        &self,
        client: &Client,
        key: Key,
        endpoint: &str,
        assertion: F,
    ) -> Result<Token>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<String>>,
    {
        let entry = self.0.lock().await.entry(key.clone()).or_default().clone();
        // Single flight per tenant/client/audience, including across cloned device clients.
        let mut cached = entry.lock().await;
        if let Some(token) = cached.as_ref().filter(|t| Instant::now() < t.expires) {
            return Ok(token.clone());
        }
        for attempt in 0..6 {
            // Projected workload assertions rotate; read the current one on every attempt.
            let assertion = assertion().await?;
            let response = client
                .post(endpoint)
                .timeout(Duration::from_secs(30))
                .form(&[
                    ("client_id", key.1.as_str()),
                    ("scope", key.2.as_str()),
                    ("grant_type", "client_credentials"),
                    (
                        "client_assertion_type",
                        "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
                    ),
                    ("client_assertion", assertion.trim()),
                ])
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(error)
                    if (error.is_timeout() || error.is_connect() || error.is_body())
                        && attempt < 5 =>
                {
                    retry(None, attempt).await;
                    continue;
                }
                Err(error) => {
                    return Err(error.without_url())
                        .context("Collector authentication transport failed; saved work retained")
                }
            };
            let status = response.status();
            if (matches!(status.as_u16(), 408 | 429) || status.is_server_error()) && attempt < 5 {
                retry(
                    response
                        .headers()
                        .get("retry-after")
                        .and_then(|h| h.to_str().ok()),
                    attempt,
                )
                .await;
                continue;
            }
            ensure!(
                status.is_success(),
                "Collector authentication returned HTTP {}; saved work retained",
                status.as_u16()
            );
            let data: Value = match response.json().await {
                Ok(data) => data,
                Err(error) if (error.is_timeout() || error.is_body()) && attempt < 5 => {
                    retry(None, attempt).await;
                    continue;
                }
                Err(error) => {
                    return Err(error.without_url())
                        .context("Invalid collector authentication response")
                }
            };
            let value = data["access_token"]
                .as_str()
                .filter(|v| !v.is_empty())
                .context("Token response missing access token")?
                .to_owned();
            let lifetime = data["expires_in"].as_u64().unwrap_or(300).min(86400);
            let token = Token {
                value,
                expires: Instant::now()
                    + Duration::from_secs(lifetime.saturating_sub(120.min(lifetime / 2))),
            };
            *cached = Some(token.clone());
            return Ok(token);
        }
        anyhow::bail!("Collector authentication retry budget exhausted; saved work retained")
    }
    pub async fn invalidate(&self, rejected: &str) {
        let entries: Vec<_> = self.0.lock().await.values().cloned().collect();
        for entry in entries {
            let mut cached = entry.lock().await;
            if cached.as_ref().is_some_and(|t| t.value == rejected) {
                *cached = None;
            }
        }
    }
}
async fn retry(header: Option<&str>, attempt: u32) {
    let delay = crate::graph::report_retry_delay(header, attempt);
    eprintln!(
        "Collector authentication temporarily unavailable; retry {}/5 in {}s",
        attempt + 1,
        delay.as_secs()
    );
    tokio::time::sleep(delay).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::post, Router};
    use std::{
        collections::VecDeque,
        sync::atomic::{AtomicUsize, Ordering},
    };
    #[derive(Clone)]
    struct Fixture {
        statuses: Arc<Mutex<VecDeque<u16>>>,
        calls: Arc<AtomicUsize>,
    }
    async fn handler(State(state): State<Fixture>) -> impl IntoResponse {
        let call = state.calls.fetch_add(1, Ordering::SeqCst);
        let status = state.statuses.lock().await.pop_front().unwrap_or(200);
        (
            StatusCode::from_u16(status).unwrap(),
            [("retry-after", "0")],
            axum::Json(
                serde_json::json!({"access_token":format!("fixture-{call}"),"expires_in":3600}),
            ),
        )
    }
    async fn server(statuses: &[u16]) -> (String, Fixture, tokio::task::JoinHandle<()>) {
        let state = Fixture {
            statuses: Arc::new(Mutex::new(statuses.iter().copied().collect())),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/token", post(handler))
            .with_state(state.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (url, state, task)
    }
    fn key(scope: &str) -> Key {
        ("tenant".into(), "client".into(), scope.into())
    }
    #[tokio::test]
    async fn retries_transient_auth_and_rereads_rotated_assertion() {
        let (url, state, task) = server(&[429, 503, 408, 200]).await;
        let reads = AtomicUsize::new(0);
        let token = TokenCache::default()
            .acquire(&Client::new(), key("graph"), &url, || async {
                reads.fetch_add(1, Ordering::SeqCst);
                Ok("synthetic-assertion".into())
            })
            .await
            .unwrap();
        assert!(!token.value.is_empty());
        assert_eq!(reads.load(Ordering::SeqCst), 4);
        assert_eq!(state.calls.load(Ordering::SeqCst), 4);
        task.abort();
    }
    #[tokio::test]
    async fn concurrent_clones_reuse_tokens_and_isolate_context() {
        let (url, state, task) = server(&[]).await;
        let cache = TokenCache::default();
        let client = Client::new();
        let mut calls = Vec::new();
        for _ in 0..12 {
            let cache = cache.clone();
            let client = client.clone();
            let url = url.clone();
            calls.push(tokio::spawn(async move {
                cache
                    .acquire(&client, key("graph"), &url, || async {
                        Ok("fixture".into())
                    })
                    .await
                    .unwrap()
            }));
        }
        let mut tokens = Vec::new();
        for call in calls {
            tokens.push(call.await.unwrap());
        }
        assert_eq!(state.calls.load(Ordering::SeqCst), 1);
        for k in [
            key("defender"),
            ("other-tenant".into(), "client".into(), "graph".into()),
            ("tenant".into(), "other-client".into(), "graph".into()),
        ] {
            cache
                .acquire(&client, k, &url, || async { Ok("fixture".into()) })
                .await
                .unwrap();
        }
        assert_eq!(state.calls.load(Ordering::SeqCst), 4);
        cache.invalidate(&tokens[0].value).await;
        let refreshed = cache
            .acquire(&client, key("graph"), &url, || async {
                Ok("fixture".into())
            })
            .await
            .unwrap();
        assert_ne!(tokens[0].value, refreshed.value);
        // An old 401 cannot evict the newer token.
        cache.invalidate(&tokens[0].value).await;
        cache
            .acquire(&client, key("graph"), &url, || async {
                Ok("fixture".into())
            })
            .await
            .unwrap();
        assert_eq!(state.calls.load(Ordering::SeqCst), 5);
        let entry = cache.0.lock().await.get(&key("graph")).unwrap().clone();
        entry.lock().await.as_mut().unwrap().expires = Instant::now();
        cache
            .acquire(&client, key("graph"), &url, || async {
                Ok("fixture".into())
            })
            .await
            .unwrap();
        assert_eq!(state.calls.load(Ordering::SeqCst), 6);
        task.abort();
    }
    #[tokio::test]
    async fn permanent_auth_errors_fail_immediately_and_transient_retries_are_bounded() {
        for (statuses, expected) in [
            (vec![400], 1),
            (vec![401], 1),
            (vec![403], 1),
            (vec![503; 6], 6),
        ] {
            let (url, state, task) = server(&statuses).await;
            let error = TokenCache::default()
                .acquire(&Client::new(), key("graph"), &url, || async {
                    Ok("NEVER-LOG-THIS".into())
                })
                .await
                .err()
                .unwrap();
            assert_eq!(state.calls.load(Ordering::SeqCst), expected);
            assert!(!format!("{error:#}").contains("NEVER-LOG-THIS"));
            task.abort();
        }
    }
    #[tokio::test]
    async fn connection_failure_is_retried() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let state = Fixture {
            statuses: Arc::new(Mutex::new(VecDeque::new())),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
            axum::serve(
                listener,
                Router::new()
                    .route("/token", post(handler))
                    .with_state(state),
            )
            .await
            .unwrap();
        });
        let reads = AtomicUsize::new(0);
        TokenCache::default()
            .acquire(
                &Client::new(),
                key("graph"),
                &format!("http://{addr}/token"),
                || async {
                    reads.fetch_add(1, Ordering::SeqCst);
                    Ok("fixture".into())
                },
            )
            .await
            .unwrap();
        assert!(reads.load(Ordering::SeqCst) > 1);
        task.abort();
    }
}
