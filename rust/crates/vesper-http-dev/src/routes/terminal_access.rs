//! A WebSocket outlives the middleware request. Recheck the same grant on a
//! short deadline, including while the client is idle or the shell is hidden.
use crate::{AppState, error::ApiError, middleware, session};
use axum::http::{HeaderMap, Method};
use std::{future::Future, time::Duration};

pub(super) enum Grant {
    Local,
    Session(String),
    Device(String),
}
impl Grant {
    pub(super) fn read(state: &AppState, headers: &HeaderMap) -> Result<Self, ApiError> {
        if middleware::cross_origin_write(&Method::POST, headers) {
            return Err(middleware::cross_origin_refused());
        }
        Ok(if state.anonymous_api {
            Self::Local
        } else if let Some(token) = middleware::companion_bearer_token(headers) {
            Self::Device(token)
        } else {
            Self::Session(session::session_token(headers))
        })
    }

    async fn valid(&self, state: &AppState) -> bool {
        match self {
            Self::Local => state.anonymous_api,
            Self::Session(token) => session::valid_session(&state.pool, token)
                .await
                .unwrap_or(false),
            Self::Device(token) => {
                vesper_realtime::companion::valid_device_token(&state.pool, token)
                    .await
                    .unwrap_or(false)
            }
        }
    }

    pub(super) async fn revoked(self, state: AppState) {
        if matches!(self, Self::Local) {
            return std::future::pending().await;
        }
        while matches!(
            tokio::time::timeout(Duration::from_secs(2), self.valid(&state)).await,
            Ok(true)
        ) {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    pub(super) async fn guard<F: Future<Output = ()>>(self, state: AppState, task: F) {
        tokio::select! {biased; ()=self.revoked(state)=>{}, ()=task=>{}}
    }
}
