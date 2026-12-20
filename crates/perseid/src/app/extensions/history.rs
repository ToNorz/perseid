//! The host chooses what to copy before an extension can see any input.
use crate::{history::HistoryItem, view};

#[derive(Clone, Copy)]
pub(in crate::app) enum HistoryInput {
    Summary,
    FullMessage,
}

impl HistoryInput {
    pub(in crate::app) fn prepare(self, item: &HistoryItem, response: bool) -> Option<Vec<u8>> {
        if matches!(self, Self::FullMessage) {
            return view::captured_message_bytes(item, response);
        }

        // Emit only fixed keys and numbers. Even a header name, request method,
        // or reason phrase can contain arbitrary text in an imported project.
        let (direction, headers, names) = if response {
            (
                "response",
                &item.response.as_ref()?.headers,
                [
                    "content-security-policy",
                    "referrer-policy",
                    "set-cookie",
                    "strict-transport-security",
                    "x-content-type-options",
                    "x-frame-options",
                ],
            )
        } else {
            (
                "request",
                &item.request.headers,
                [
                    "authorization",
                    "content-type",
                    "cookie",
                    "origin",
                    "proxy-authorization",
                    "referer",
                ],
            )
        };
        let counts = names.map(|name| {
            let count = headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                .count();
            (name, count)
        });
        let header_counts = std::collections::BTreeMap::from(counts);
        Some(
            serde_json::json!({ "direction": direction, "header_counts": header_counts })
                .to_string()
                .into_bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::{EXAMPLE, Extension, Extensions};
    use super::*;
    use crate::history::Phase;
    use crate::proxy::{CapturedBody, ExchangeResult, RequestInfo, ResponseHead};
    use serde_json::{Value, json};

    #[test]
    fn header_audit_poc() {
        let mut item = HistoryItem {
            id: 1,
            number: 1,
            timestamp: std::time::SystemTime::UNIX_EPOCH,
            request: RequestInfo {
                method: "POST".into(),
                uri: "https://user:secret@example.test/private?token=secret".into(),
                scheme: "https".into(),
                host: "example.test".into(),
                path: "/private?token=secret".into(),
                version: "HTTP/1.1".into(),
                headers: vec![
                    ("Authorization".into(), "Bearer secret".into()),
                    ("proxy-authorization".into(), "Basic secret".into()),
                    ("COOKIE".into(), "session=secret".into()),
                    ("X-Secret".into(), "secret".into()),
                ],
            },
            request_body: CapturedBody::from_bytes(b"password=secret".to_vec()),
            response: Some(ResponseHead {
                version: "HTTP/1.1".into(),
                status: 200,
                reason: "secret".into(),
                headers: vec![
                    ("Set-Cookie".into(), "a=secret".into()),
                    ("set-cookie".into(), "b=secret".into()),
                    ("Strict-Transport-Security".into(), "max-age=60".into()),
                    ("Location".into(), "/?code=secret".into()),
                ],
            }),
            phase: Phase::Finished {
                duration: std::time::Duration::ZERO,
                result: ExchangeResult::Response {
                    body: CapturedBody::from_bytes(b"secret".to_vec()),
                },
            },
        };
        let mut state = Extensions::default();
        let audit = state
            .library
            .add(Extension::parse(EXAMPLE).unwrap())
            .unwrap();
        state.open(audit);
        let echo = Extension::parse(r#"{"name":"Echo","steps":["trim"]}"#).unwrap();
        for (response, direction, expected) in [
            (
                false,
                "request",
                json!({
                    "authorization": 1, "content-type": 0, "cookie": 1,
                    "origin": 0, "proxy-authorization": 1, "referer": 0
                }),
            ),
            (
                true,
                "response",
                json!({
                    "content-security-policy": 0, "referrer-policy": 0, "set-cookie": 2,
                    "strict-transport-security": 1, "x-content-type-options": 0, "x-frame-options": 0
                }),
            ),
        ] {
            state.receive(HistoryInput::FullMessage.prepare(&item, response).unwrap());
            assert!(state.input.contains("secret"));
            state.output = Some(state.input.clone());
            state.receive(HistoryInput::Summary.prepare(&item, response).unwrap());
            assert!(state.output.is_none());
            // Check the complete input available even to an identity transform.
            let input = echo.run(&state.input).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&input).unwrap(),
                json!({"direction": direction, "header_counts": expected})
            );
            let output = state.library.0[audit].tool.run(&state.input).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&output).unwrap(), expected);
        }
        item.response = None;
        assert!(HistoryInput::Summary.prepare(&item, true).is_none());
    }
}
