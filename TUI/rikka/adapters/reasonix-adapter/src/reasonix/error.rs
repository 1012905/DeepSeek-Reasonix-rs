use thiserror::Error;

use crate::error::AdapterError;
use crate::error::ErrorCode;

#[derive(Debug, Error)]
pub enum Error {
    #[error("http request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("http {status}: {body}")]
    Status {
        status: u16,
        body: String,
        code: Option<String>,
    },
    #[error("invalid json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("sse: {0}")]
    Sse(String),
    #[error("invalid cursor: {0}")]
    Cursor(String),
    #[error("invalid parameter: {0}")]
    InvalidParam(String),
    /// 宿主明确拒绝：HTTP 拒绝带 status，prepare/commit 在应答体里拒绝时没有，
    /// 两者都按业务错误原样透出
    #[error("{message}")]
    Refused {
        status: Option<u16>,
        message: String,
    },
}

impl Error {
    pub fn adapter_error(&self) -> AdapterError {
        match self {
            Self::Http(_) => AdapterError::new(ErrorCode::Internal, self.to_string(), true),
            Self::Status { status, code, .. } => {
                let error_code = match *status {
                    401 | 403 => ErrorCode::Auth,
                    429 => ErrorCode::RateLimit,
                    500..=599 => ErrorCode::Internal,
                    _ => ErrorCode::Protocol,
                };
                let message = code
                    .as_ref()
                    .map(|code| format!("{code}: {self}"))
                    .unwrap_or_else(|| self.to_string());
                AdapterError::new(
                    error_code,
                    message,
                    *status >= 500 || *status == 409 || *status == 429,
                )
            }
            Self::Json(_) => AdapterError::new(ErrorCode::Protocol, self.to_string(), false),
            Self::Sse(_) => AdapterError::new(ErrorCode::Internal, self.to_string(), true),
            Self::Cursor(_) | Self::InvalidParam(_) | Self::Refused { .. } => {
                AdapterError::new(ErrorCode::Protocol, self.to_string(), false)
            }
        }
    }

    /// 请求有没有可能已经被宿主应用：传输中断与 5xx 都算不确定，
    /// 4xx 拒绝与应答体里的拒绝则确定没动过
    pub fn maybe_applied(&self) -> bool {
        match self {
            Self::Http(_) => true,
            Self::Refused { status, .. } => status.is_some_and(|status| status >= 500),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_auth_rate_limit_and_server_statuses() {
        let auth = Error::Status {
            status: 401,
            body: "Unauthorized".into(),
            code: None,
        };
        assert_eq!(auth.adapter_error().code, ErrorCode::Auth);

        let limited = Error::Status {
            status: 429,
            body: "slow down".into(),
            code: Some("rate.limited".into()),
        };
        let error = limited.adapter_error();
        assert_eq!(error.code, ErrorCode::RateLimit);
        assert!(error.retryable);

        let server = Error::Status {
            status: 503,
            body: "busy".into(),
            code: None,
        };
        assert_eq!(server.adapter_error().code, ErrorCode::Internal);
    }

    #[test]
    fn maps_plain_and_structured_status_messages() {
        let plain = Error::Status {
            status: 415,
            body: "bad content type".into(),
            code: None,
        };
        assert!(plain.adapter_error().message.contains("415"));

        let structured = Error::Status {
            status: 409,
            body: "busy".into(),
            code: Some("session.busy".into()),
        };
        let error = structured.adapter_error();
        assert!(error.message.contains("session.busy"));
        assert!(error.retryable);
    }

    #[test]
    fn refused_host_errors_stay_business_and_not_retryable() {
        let refused = Error::Refused {
            status: Some(500),
            message: "cannot rewind while a turn is running".into(),
        };
        let error = refused.adapter_error();
        assert_eq!(error.code, ErrorCode::Protocol);
        assert_eq!(error.message, "cannot rewind while a turn is running");
        assert!(!error.retryable);
        assert!(refused.maybe_applied());
        assert!(
            !Error::Refused {
                status: Some(400),
                message: "bad turn".into()
            }
            .maybe_applied()
        );
    }
}
