//! On-demand text transforms. Manifests describe data, never executable code.
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

pub(super) const MAX_MANIFEST: usize = 16 * 1024;
pub(super) const MAX_TEXT: usize = 256 * 1024;
const SIZE_ERROR: &str = "Input and each step's output must fit in 256 KiB.";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Extension {
    pub name: String,
    #[serde(default)]
    pub description: String,
    steps: Vec<Step>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Trim,
    Headers,
    Header(String),
    BodyOrText,
    QueryPairs,
    PrettyJson,
    CompactJson,
    JsonPointer(String),
    Base64Decode,
    Base64Encode,
    UniqueLines,
    Replace { find: String, with: String },
}

pub(super) fn catalog() -> Vec<Extension> {
    serde_json::from_str(include_str!("catalog.json")).expect("bundled extension catalog")
}

pub(super) fn read_manifest(path: &Path) -> Result<String, String> {
    let mut text = String::new();
    if !path.is_file() {
        return Err("Choose a regular JSON file.".into());
    }
    std::fs::File::open(path)
        .and_then(|f| f.take((MAX_MANIFEST + 1) as u64).read_to_string(&mut text))
        .map_err(|e| e.to_string())?;
    Extension::parse(&text)?;
    Ok(text)
}

impl Extension {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MAX_MANIFEST {
            return Err("Manifest exceeds 16 KiB.".into());
        }
        // Windows editors may prefix UTF-8 files with a byte order mark.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let extension: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        extension.validate()?;
        Ok(extension)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty()
            || self.name.trim() != self.name
            || self.name.chars().count() > 48
            || self.name.contains(char::is_control)
        {
            return Err(
                "Use a name of 1–48 characters without surrounding spaces or control characters."
                    .into(),
            );
        }
        if self.description.chars().count() > 240 || self.description.contains(char::is_control) {
            return Err("Use a single-line description of at most 240 characters.".into());
        }
        if !(1..=16).contains(&self.steps.len()) {
            return Err("Provide 1–16 steps.".into());
        }
        for step in &self.steps {
            match step {
                Step::Header(name)
                    if name.is_empty()
                        || !name.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
                        }) =>
                {
                    return Err("Invalid HTTP header name.".into());
                }
                Step::JsonPointer(p) if !p.is_empty() && !p.starts_with('/') => {
                    return Err("A JSON pointer must be empty or start with /.".into());
                }
                Step::Replace { find, .. } if find.is_empty() => {
                    return Err("Replacement needs a non-empty find string.".into());
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn run(&self, input: &str) -> Result<String, String> {
        // Only the immutable manifest and input cross the unwind boundary.
        // Publish a result only after every step succeeds.
        isolated_run(|| self.transform(input))
    }

    fn transform(&self, input: &str) -> Result<String, String> {
        if input.len() > MAX_TEXT {
            return Err(SIZE_ERROR.into());
        }
        let mut value = input.to_owned();
        for (i, step) in self.steps.iter().enumerate() {
            value = step
                .apply(&value)
                .map_err(|e| format!("Step {}: {e}", i + 1))?;
            if value.len() > MAX_TEXT {
                return Err(SIZE_ERROR.into());
            }
        }
        Ok(value)
    }
}

fn isolated_run(
    run: impl FnOnce() -> Result<String, String> + std::panic::UnwindSafe,
) -> Result<String, String> {
    std::panic::catch_unwind(run)
        .unwrap_or_else(|_| Err("Extension stopped unexpectedly. No output was produced.".into()))
}

// Bound pretty-printing even for deeply nested arrays with many elements.
#[derive(Default)]
struct Output(Vec<u8>);

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_TEXT - self.0.len() {
            return Err(io::Error::other(SIZE_ERROR));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn split_message(input: &str) -> Option<(&str, &str)> {
    input
        .split_once("\r\n\r\n")
        .or_else(|| input.split_once("\n\n"))
}

fn request_target(line: &str) -> Option<&str> {
    let mut fields = line.split_ascii_whitespace();
    let method = fields.next()?;
    let target = fields.next()?;
    let version = fields.next()?.strip_prefix("HTTP/")?;
    (method.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
        && version.starts_with(|c: char| c.is_ascii_digit())
        && fields.next().is_none())
    .then_some(target)
}

impl Step {
    fn apply(&self, input: &str) -> Result<String, String> {
        match self {
            Self::Trim => Ok(input.trim().into()),
            Self::Headers => Ok(split_message(input).map_or(input, |(head, _)| head).into()),
            Self::Header(name) => {
                let values: Vec<_> = split_message(input)
                    .map_or(input, |(head, _)| head)
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.trim())
                    .collect();
                if values.is_empty() {
                    return Err(format!("No {name} header found."));
                }
                Ok(values.join("\n"))
            }
            Self::BodyOrText => {
                let http = input.lines().next().is_some_and(|line| {
                    line.starts_with("HTTP/") || request_target(line).is_some()
                });
                Ok(if http {
                    split_message(input)
                        .ok_or("Missing HTTP body separator.")?
                        .1
                } else {
                    input
                }
                .into())
            }
            Self::QueryPairs => {
                let line = input.lines().next().unwrap_or_default();
                let target = request_target(line).unwrap_or(line);
                let query = target
                    .split('#')
                    .next()
                    .unwrap_or_default()
                    .split_once('?')
                    .ok_or("Expected a URL or request with a query string.")?
                    .1;
                let mut out = Output::default();
                for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                    writeln!(out, "{key} = {value}").map_err(|e| e.to_string())?;
                }
                out.0.pop();
                String::from_utf8(out.0).map_err(|e| e.to_string())
            }
            Self::PrettyJson | Self::CompactJson | Self::JsonPointer(_) => {
                let json: serde_json::Value =
                    serde_json::from_str(input).map_err(|e| e.to_string())?;
                let value = if let Self::JsonPointer(path) = self {
                    let selected = json.pointer(path).ok_or("JSON pointer did not match.")?;
                    if let Some(text) = selected.as_str() {
                        return Ok(text.to_owned());
                    }
                    selected
                } else {
                    &json
                };
                let mut out = Output::default();
                if matches!(self, Self::PrettyJson) {
                    serde_json::to_writer_pretty(&mut out, value)
                } else {
                    serde_json::to_writer(&mut out, value)
                }
                .map_err(|e| e.to_string())?;
                String::from_utf8(out.0).map_err(|e| e.to_string())
            }
            Self::Base64Decode => {
                let bytes = [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD]
                    .into_iter()
                    .find_map(|codec| codec.decode(input).ok())
                    .ok_or("Invalid Base64.")?;
                String::from_utf8(bytes).map_err(|_| "Decoded content is not UTF-8.".into())
            }
            Self::Base64Encode => Ok(STANDARD.encode(input)),
            Self::UniqueLines => {
                let mut seen = HashSet::new();
                Ok(input
                    .lines()
                    .filter(|line| seen.insert(*line))
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            Self::Replace { find, with } => {
                let growth = with.len().saturating_sub(find.len());
                if growth > 0 && input.matches(find).count() > (MAX_TEXT - input.len()) / growth {
                    return Err(SIZE_ERROR.into());
                }
                Ok(input.replace(find, with))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_tools_process_messages_and_text() {
        let cases = [
            (
                "JSON formatter",
                "HTTP/1.1 200 OK\r\n\r\n{\"a\":1}",
                "{\n  \"a\": 1\n}",
            ),
            (
                "Query parameters",
                "GET /?x=hello+world&x=%2B HTTP/1.1\r\nHost: example.test\r\n\r\n",
                "x = hello world\nx = +",
            ),
            (
                "Header viewer",
                "POST / HTTP/1.1\nHost: test\n\nbody",
                "POST / HTTP/1.1\nHost: test",
            ),
            (
                "Cookie viewer",
                "HTTP/1.1 200 OK\r\nset-cookie: a=1\r\nSet-Cookie: b=2\r\n\r\nSet-Cookie: ignored",
                "a=1\nb=2",
            ),
            ("Base64 reader", " YWJjZA \n", "abcd"),
            ("Unique lines", "one\r\ntwo\none\n", "one\ntwo"),
        ];
        let tools = catalog();
        assert_eq!(tools.len(), cases.len());
        for (name, input, expected) in cases {
            let tool = tools.iter().find(|t| t.name == name).unwrap();
            tool.validate().unwrap();
            assert_eq!(tool.run(input).unwrap(), expected, "{name}");
        }
    }

    #[test]
    fn panic_discards_partial_work_and_next_run_succeeds() {
        let error = isolated_run(|| panic!("private diagnostic")).unwrap_err();
        assert_eq!(
            error,
            "Extension stopped unexpectedly. No output was produced."
        );
        let tool = Extension::parse(r#"{"name":"Clean","steps":["trim"]}"#).unwrap();
        assert_eq!(tool.run(" next ").unwrap(), "next");
    }

    #[test]
    fn custom_steps_chain_in_order() {
        let tool = Extension::parse(r#"{"name":"First","steps":["body_or_text",{"json_pointer":"/items/0"},{"replace":{"find":"a","with":"b"}},"base64_encode"]}"#).unwrap();
        assert_eq!(tool.run("{\n\n\"items\":[\"a\"]}").unwrap(), "Yg==");
        let json = r#"{"note":"uses HTTP/2"}"#;
        assert_eq!(Step::BodyOrText.apply(json).unwrap(), json);
        assert!(tool.run("{}").unwrap_err().contains("Step 2"));
        assert!(tool.run("not JSON").is_err());
        assert_eq!(Step::CompactJson.apply(" [1, 2] ").unwrap(), "[1,2]");
        assert!(Step::Base64Decode.apply("/w==").is_err());
        assert!(Step::QueryPairs.apply("/path").is_err());
        assert!(
            Step::Header("X".into())
                .apply("GET / HTTP/1.1\n\nX: value")
                .is_err()
        );
    }

    #[test]
    fn rejects_invalid_definitions_and_unbounded_expansion() {
        for bad in [
            "{}",
            r#"{"name":" ","steps":["trim"]}"#,
            r#"{"name":"test","steps":[]}"#,
            r#"{"name":"test","steps":["unknown"]}"#,
            r#"{"name":"test","steps":["trim"],"extra":1}"#,
            r#"{"name":"test","steps":[{"replace":{"find":"","with":"more"}}]}"#,
            r#"{"name":"test","steps":[{"header":"x:y"}]}"#,
            r#"{"name":"test","steps":[{"json_pointer":"invalid"}]}"#,
        ] {
            assert!(Extension::parse(bad).is_err(), "{bad}");
        }
        let tool =
            Extension::parse(r#"{"name":"test","steps":[{"replace":{"find":"a","with":"aa"}}]}"#)
                .unwrap();
        assert!(tool.run(&"a".repeat(MAX_TEXT)).is_err());
        assert!(tool.run(&"b".repeat(MAX_TEXT + 1)).is_err());
        let input = format!("[{}0]", "0,".repeat(MAX_TEXT / 3));
        assert!(Step::PrettyJson.apply(&input).is_err());
    }

    #[test]
    fn imports_valid_files_only() {
        let path = std::env::temp_dir().join(format!("Perseid 拡張 {}.json", std::process::id()));
        let manifest = r#"{"name":"Trim","steps":["trim"]}"#;
        std::fs::write(&path, manifest).unwrap();
        assert_eq!(read_manifest(&path).unwrap(), manifest);
        let windows_json = format!("\u{feff}\r\n{manifest}\r\n");
        std::fs::write(&path, windows_json).unwrap();
        let tool = Extension::parse(&read_manifest(&path).unwrap()).unwrap();
        assert_eq!(tool.run(" text\r\n").unwrap(), "text");
        std::fs::write(&path, " ".repeat(MAX_MANIFEST + 1)).unwrap();
        assert!(read_manifest(&path).unwrap_err().contains("16 KiB"));
        std::fs::remove_file(&path).unwrap();
        assert!(read_manifest(&path).is_err());
    }
}
