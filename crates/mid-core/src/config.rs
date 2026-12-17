//! Per-client network configuration: proxy, authentication, cookies, referrer and custom
//! headers. Baked into the `reqwest::Client` so every request (probe + each segment) carries
//! it without threading state through the engine.

use crate::error::{Error, Result};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, COOKIE, REFERER};
use serde::{Deserialize, Serialize};

/// Authentication to send on every request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "scheme", rename_all = "lowercase")]
pub enum Auth {
    Basic { user: String, pass: String },
    Bearer { token: String },
}

/// Network configuration for a [`crate::download::Downloader`].
///
/// Note: reqwest supports Basic/Bearer auth and HTTP(S)/SOCKS proxies. NTLM/Negotiate/
/// Kerberos (which IDM lists) are not supported natively and are out of scope here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientConfig {
    /// Overrides the default `mid/<version>` user-agent.
    pub user_agent: Option<String>,
    pub referrer: Option<String>,
    /// Raw `Cookie` header value, e.g. `a=1; b=2`.
    pub cookies: Option<String>,
    /// Proxy URL, e.g. `http://host:8080` or `socks5://host:1080`.
    pub proxy: Option<String>,
    /// Extra custom headers.
    pub headers: Vec<(String, String)>,
    pub auth: Option<Auth>,
}

/// Build the default header map (everything except user-agent, which is set on the builder).
pub fn build_headers(cfg: &ClientConfig) -> Result<HeaderMap> {
    let mut h = HeaderMap::new();
    let val = |s: &str| HeaderValue::from_str(s).map_err(|e| Error::other(e.to_string()));

    if let Some(r) = &cfg.referrer {
        h.insert(REFERER, val(r)?);
    }
    if let Some(c) = &cfg.cookies {
        h.insert(COOKIE, val(c)?);
    }
    match &cfg.auth {
        Some(Auth::Basic { user, pass }) => {
            let token = base64_encode(format!("{user}:{pass}").as_bytes());
            h.insert(AUTHORIZATION, val(&format!("Basic {token}"))?);
        }
        Some(Auth::Bearer { token }) => {
            h.insert(AUTHORIZATION, val(&format!("Bearer {token}"))?);
        }
        None => {}
    }
    for (k, v) in &cfg.headers {
        let name = HeaderName::from_bytes(k.as_bytes()).map_err(|e| Error::other(e.to_string()))?;
        h.insert(name, val(v)?);
    }
    Ok(h)
}

/// Minimal standard base64 (for the Basic auth header) — avoids pulling a crate for ~15 lines.
fn base64_encode(input: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(A[((n >> 18) & 63) as usize] as char);
        out.push(A[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            A[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            A[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_known_vectors() {
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
    }

    #[test]
    fn headers_carry_auth_cookie_referrer() {
        let cfg = ClientConfig {
            referrer: Some("https://ref.example".into()),
            cookies: Some("sid=abc".into()),
            auth: Some(Auth::Basic {
                user: "user".into(),
                pass: "pass".into(),
            }),
            headers: vec![("X-Token".into(), "42".into())],
            ..Default::default()
        };
        let h = build_headers(&cfg).unwrap();
        assert_eq!(h.get(AUTHORIZATION).unwrap(), "Basic dXNlcjpwYXNz");
        assert_eq!(h.get(COOKIE).unwrap(), "sid=abc");
        assert_eq!(h.get(REFERER).unwrap(), "https://ref.example");
        assert_eq!(h.get("X-Token").unwrap(), "42");
    }

    #[test]
    fn bearer_auth() {
        let cfg = ClientConfig {
            auth: Some(Auth::Bearer {
                token: "xyz".into(),
            }),
            ..Default::default()
        };
        let h = build_headers(&cfg).unwrap();
        assert_eq!(h.get(AUTHORIZATION).unwrap(), "Bearer xyz");
    }
}
