//! Sort exchanges as units. The same keys drive cached and project-backed rows.
use super::util::{self, TitleCache};
use crate::{history::HistoryItem, project::HttpHistoryRow, site_map};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Column {
    #[default]
    Number,
    Host,
    Method,
    Url,
    Params,
    Status,
    Length,
    Mime,
    Extension,
    Title,
    Tls,
    Time,
}

pub(super) const HEADERS: [(Column, &str); 12] = [
    (Column::Number, "#"),
    (Column::Host, "Host"),
    (Column::Method, "Method"),
    (Column::Url, "URL"),
    (Column::Params, "Params"),
    (Column::Status, "Status code"),
    (Column::Length, "Length"),
    (Column::Mime, "MIME type"),
    (Column::Extension, "Extension"),
    (Column::Title, "Title"),
    (Column::Tls, "TLS"),
    (Column::Time, "Time"),
];

#[derive(Clone, Copy, Default)]
pub(super) struct Sort {
    pub column: Column,
    pub descending: bool,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Value {
    Number(u64),
    Text(String),
    Time(std::time::SystemTime),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Directed {
    Ascending(Value),
    Descending(std::cmp::Reverse<Value>),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key(bool, Directed, u64);

impl Sort {
    pub fn toggle(&mut self, column: Column) {
        self.descending = self.column == column && !self.descending;
        self.column = column;
    }

    fn key(
        self,
        item: &HistoryItem,
        params: impl FnOnce() -> usize,
        title: impl FnOnce() -> String,
    ) -> Key {
        let text = |s: String| Value::Text(s.to_lowercase());
        let value = match self.column {
            Column::Number => Value::Number(item.number),
            Column::Host => text(util::request_host_label(item)),
            Column::Method => text(item.request.method.clone()),
            Column::Url => text(util::request_path_label(item)),
            Column::Params => Value::Number(params() as u64),
            Column::Status => Value::Number(u64::from(item.status().unwrap_or_default())),
            Column::Length => Value::Number(item.transferred()),
            Column::Mime => text(site_map::mime_label(&util::mime_type(item))),
            Column::Extension => text(util::request_extension(item)),
            Column::Title => text(title()),
            Column::Tls => Value::Number(u64::from(util::request_uses_tls(item))),
            Column::Time => Value::Time(item.timestamp),
        };
        // Leave missing status codes at the bottom in either direction.
        let missing = self.column == Column::Status && item.status().is_none();
        let directed = if self.descending {
            Directed::Descending(std::cmp::Reverse(value))
        } else {
            Directed::Ascending(value)
        };
        Key(missing, directed, item.number)
    }

    pub fn stored(self, row: &HttpHistoryRow) -> Key {
        self.key(
            &row.item,
            || row.summary.parameters,
            || row.summary.title.clone(),
        )
    }

    pub fn cached(self, item: &HistoryItem, cache: &TitleCache) -> Key {
        self.key(
            item,
            || site_map::request_parameter_count(&item.request, &item.request_body).count,
            || util::history_title(cache, item),
        )
    }
}
