//! Editable Repeater: request tabs, a raw request editor, and direct replay.
//!
//! The layout follows Burp's Repeater: a strip of request tabs, a target bar
//! with Send, the editable request on the left, and the response on the right.
//! Repeater uses its own replay engine rather than going back through the local
//! proxy listener, so it also works when the proxy is stopped.

use std::time::{Duration, Instant};

use crate::proxy::{
    DEFAULT_REPEATER_TIMEOUT, Repeater, RepeaterConfig, RepeaterError, RepeaterRequest,
    RepeaterResult, WebSocketDirection, WebSocketOpcode, split_raw_request,
};
use egui::TextEdit;

use super::message_view::message_text;
use super::widgets::{empty_state, section_tab};
use super::*;
use crate::project::{RepeaterResponseWorkspace, RepeaterWorkspace};
use crate::view::{self, MessageViews};

const REPEATER_TABS_ID: &str = "perseid.repeater.tabs";
const REPEATER_TOOLBAR_ID: &str = "perseid.repeater.toolbar";
const REPEATER_REQUEST_ID: &str = "perseid.repeater.request";

pub(super) struct RepeaterTab {
    /// Stable id for egui state and response matching.
    id: u64,
    title: String,
    scheme: String,
    host: String,
    /// Full editable request; binary body bytes have reversible byte escapes.
    request: String,
    body_escaped: bool,
    body_incomplete: bool,
    /// Retain conflicting old workspace bytes until the user edits the body.
    legacy_body: Option<crate::project::BodyWorkspace>,
    /// Seed warning, for example when the captured body was truncated.
    note: Option<String>,
    response: Option<RepeaterReply>,
    pending: Option<u64>,
    pending_since: Option<Instant>,
    error: Option<String>,
    response_view: MessageView,
    websocket: Option<WebSocketReplay>,
}

struct WebSocketReplay {
    connection_id: u64,
    live_connection_id: Option<u64>,
    url: String,
    direction: WebSocketDirection,
    opcode: WebSocketOpcode,
    draft: String,
    selected_message: Option<u64>,
    truncated: bool,
}

struct RepeaterReply {
    views: MessageViews,
    status: u16,
    reason: String,
    duration: Duration,
    size: u64,
    truncated: bool,
    body_complete: bool,
    body_error: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum ReplayScope {
    Off,
    Unrestricted,
    InScope,
    Blocked,
}

/// Check the same absolute URI the transport receives. A virtual Host
/// header may differ, and credentials and query strings must stay out of
/// the toolbar and saved scope errors.
fn replay_destination(
    uri: &http::Uri,
    enforce: bool,
    rules: &BTreeSet<String>,
) -> Option<(String, ReplayScope)> {
    let host = uri.host().filter(|host| !host.is_empty())?;
    let authority = uri.authority()?.as_str().rsplit('@').next()?;
    let destination = format!("{}://{authority}", uri.scheme_str()?);
    let scope = if !enforce {
        ReplayScope::Off
    } else if rules
        .iter()
        .all(|rule| rule.trim().trim_end_matches('.').is_empty())
    {
        ReplayScope::Unrestricted
    } else if crate::site_map::host_in_scope(host, rules) {
        ReplayScope::InScope
    } else {
        ReplayScope::Blocked
    };
    Some((destination, scope))
}

impl RepeaterTab {
    pub(super) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn id(&self) -> u64 {
        self.id
    }

    pub(super) fn title(&self) -> &str {
        &self.title
    }

    pub(super) fn scheme(&self) -> &str {
        &self.scheme
    }

    pub(super) fn host(&self) -> &str {
        &self.host
    }

    pub(super) fn request(&self) -> &str {
        &self.request
    }

    pub(super) fn request_views(&self) -> MessageViews {
        let (head, _) = split_raw_request(&self.request);
        view::editor_views(head, &self.request_body_bytes())
    }

    pub(super) fn request_body_bytes(&self) -> Vec<u8> {
        super::replay_body::bytes(&self.request, self.body_escaped, false).unwrap_or_default()
    }

    pub(super) fn response_raw(&self) -> Option<&str> {
        self.response.as_ref().map(|reply| reply.views.raw.as_str())
    }

    pub(super) fn response_status(&self) -> Option<u16> {
        self.response.as_ref().map(|reply| reply.status)
    }

    pub(super) fn response_size(&self) -> u64 {
        self.response.as_ref().map_or(0, |reply| reply.size)
    }

    pub(super) fn response_duration(&self) -> Option<Duration> {
        self.response.as_ref().map(|reply| reply.duration)
    }

    pub(super) fn response_views(&self) -> Option<&MessageViews> {
        self.response.as_ref().map(|reply| &reply.views)
    }

    fn new(id: u64) -> Self {
        Self {
            id,
            title: "New request".to_string(),
            scheme: "https".to_string(),
            host: String::new(),
            request: "GET / HTTP/1.1\nHost: \n\n".to_string(),
            body_escaped: false,
            body_incomplete: false,
            legacy_body: None,
            note: None,
            response: None,
            pending: None,
            pending_since: None,
            error: None,
            response_view: MessageView::Pretty,
            websocket: None,
        }
    }

    pub(super) fn from_history(id: u64, item: &crate::history::HistoryItem) -> Self {
        let path = if item.request.path.is_empty() {
            &item.request.host
        } else {
            &item.request.path
        };
        let target = path.split('?').next().unwrap_or(path);
        let mut title = format!("#{} {} {}", item.number, item.request.method, target);
        if title.chars().count() > 56 {
            title = title.chars().take(53).collect::<String>();
            title.push_str("...");
        }
        let scheme = if item.request.scheme.is_empty() {
            "http".to_string()
        } else {
            item.request.scheme.clone()
        };
        let mut tab = Self {
            id,
            title,
            scheme,
            host: item.request.host.clone(),
            request: view::replay_request_head(item),
            body_escaped: false,
            body_incomplete: false,
            legacy_body: None,
            note: None,
            response: None,
            pending: None,
            pending_since: None,
            error: None,
            response_view: MessageView::Pretty,
            websocket: None,
        };
        super::replay_body::inline(
            Some(&crate::project::BodyWorkspace::from_body(
                &item.request_body,
            )),
            &mut tab.request,
            &mut tab.body_escaped,
            &mut tab.body_incomplete,
            false,
        );
        tab
    }

    /// Seed a representative replay response for the documentation screenshot.
    #[cfg(feature = "screenshots")]
    pub(super) fn seed_screenshot_response(&mut self) {
        let body = crate::proxy::CapturedBody::from_bytes(
            br#"{
  "items": [
    { "id": 1, "name": "Router", "in_stock": true },
    { "id": 2, "name": "Cable", "in_stock": true }
  ],
  "served_by": "demo-api"
}"#
            .to_vec(),
        );
        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Content-Length".to_string(), body.total_len().to_string()),
            (
                "Server".to_string(),
                "DemoServer/1.0 Python/3.14.7".to_string(),
            ),
        ];
        self.response = Some(RepeaterReply {
            views: view::response_views_from_parts("HTTP/1.1", 200, "OK", &headers, &body),
            status: 200,
            reason: "OK".to_string(),
            duration: Duration::from_millis(18),
            size: body.total_len(),
            truncated: false,
            body_complete: true,
            body_error: None,
        });
        self.pending = None;
        self.pending_since = None;
        self.error = None;
        self.response_view = MessageView::Pretty;
    }
}

impl PerseidApp {
    /// Send the currently selected HTTP exchange to a new Repeater tab.
    pub(super) fn send_selected_to_repeater(&mut self) {
        let Some(item) = self
            .selected
            .and_then(|id| self.selected_http_item(id))
            .filter(|item| !item.is_tunnel())
            .cloned()
        else {
            return;
        };
        self.send_history_to_repeater(&item);
    }

    pub(super) fn send_history_to_repeater(&mut self, item: &crate::history::HistoryItem) {
        let id = self.repeater_next_tab;
        self.repeater_next_tab += 1;
        self.repeater_tabs.push(RepeaterTab::from_history(id, item));
        self.repeater_active = self.repeater_tabs.len() - 1;
        self.main_tab = MainTab::Repeater;
    }

    pub(super) fn send_websocket_to_repeater(
        &mut self,
        item: &crate::websocket_history::WebSocketMessageItem,
    ) {
        let id = self.repeater_next_tab;
        self.repeater_next_tab += 1;
        let mut tab = RepeaterTab::new(id);
        tab.title = format!("WS #{}", item.number);
        let draft = match item.opcode {
            WebSocketOpcode::Text => String::from_utf8_lossy(item.payload.data()).into_owned(),
            WebSocketOpcode::Binary => item
                .payload
                .data()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<Vec<_>>()
                .join(" "),
        };
        tab.websocket = Some(WebSocketReplay {
            connection_id: item.connection.id,
            live_connection_id: self.websocket_live_ids.get(&item.id).copied(),
            url: item.connection.url.clone(),
            direction: item.direction,
            opcode: item.opcode,
            draft,
            selected_message: Some(item.id),
            truncated: item.payload.is_truncated()
                || !item.payload.is_complete()
                || (item.opcode == WebSocketOpcode::Text
                    && std::str::from_utf8(item.payload.data()).is_err()),
        });
        self.repeater_tabs.push(tab);
        self.repeater_active = self.repeater_tabs.len() - 1;
        self.main_tab = MainTab::Repeater;
    }

    /// Poll the replay engine and attach results to their request tabs.
    pub(super) fn drain_repeater_results(&mut self) {
        let (responses, running) = {
            let Some(repeater) = &self.repeater else {
                return;
            };
            let mut responses = Vec::new();
            while let Some(response) = repeater.try_recv() {
                responses.push(response);
            }
            (responses, repeater.is_running())
        };

        for response in responses {
            let Some(tab) = self
                .repeater_tabs
                .iter_mut()
                .find(|tab| tab.pending == Some(response.id))
            else {
                continue;
            };
            tab.pending = None;
            tab.pending_since = None;
            match response.result {
                RepeaterResult::Response {
                    version,
                    status,
                    reason,
                    headers,
                    body,
                    body_error,
                } => {
                    tab.error = None;
                    tab.response = Some(RepeaterReply {
                        views: view::response_views_from_parts(
                            &version, status, &reason, &headers, &body,
                        ),
                        status,
                        reason,
                        duration: response.duration,
                        size: body.total_len(),
                        truncated: body.is_truncated(),
                        body_complete: body.is_complete(),
                        body_error,
                    });
                }
                RepeaterResult::Failed { error } => {
                    tab.response = None;
                    tab.error = Some(error);
                }
            }
        }

        if !running {
            // The runtime thread died outside the normal shutdown path. Clear
            // the handle so the next Send can start a fresh engine, and stop
            // any tab from waiting forever.
            self.repeater = None;
            for tab in &mut self.repeater_tabs {
                if tab.pending.take().is_some() {
                    tab.pending_since = None;
                    tab.error = Some("the Repeater engine stopped unexpectedly".to_string());
                }
            }
        }
    }

    pub(super) fn repeater_view(&mut self, ui: &mut egui::Ui) {
        self.repeater_tab_strip(ui);

        if self.repeater_tabs.is_empty() {
            self.repeater_empty(ui);
            return;
        }

        self.repeater_active = self.repeater_active.min(self.repeater_tabs.len() - 1);
        if self.repeater_tabs[self.repeater_active].websocket.is_some() {
            self.websocket_repeater_view(ui);
            return;
        }
        self.repeater_toolbar(ui);
        self.repeater_editor(ui);
    }

    fn repeater_tab_strip(&mut self, ui: &mut egui::Ui) {
        let mut activate = None;
        let mut close = None;
        let mut new_tab = false;

        egui::Panel::top(REPEATER_TABS_ID)
            .frame(
                egui::Frame::NONE
                    .fill(theme::surface())
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("+").on_hover_text("New Repeater tab").clicked() {
                        new_tab = true;
                    }
                    egui::ScrollArea::horizontal()
                        .id_salt("perseid.repeater.tabs.scroll")
                        .auto_shrink([true, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (index, tab) in self.repeater_tabs.iter().enumerate() {
                                    if section_tab(ui, index == self.repeater_active, &tab.title)
                                        .clicked()
                                    {
                                        activate = Some(index);
                                    }
                                    if ui
                                        .small_button("×")
                                        .on_hover_text("Close this Repeater tab")
                                        .clicked()
                                    {
                                        close = Some(index);
                                    }
                                    ui.add_space(2.0);
                                }
                            });
                        });
                });
            });

        if let Some(index) = activate {
            self.repeater_active = index;
            ui.ctx().memory_mut(|memory| memory.stop_text_input());
        }
        if let Some(index) = close {
            self.close_repeater_tab(index);
        }
        if new_tab {
            self.new_repeater_tab();
        }
    }

    fn repeater_empty(&mut self, ui: &mut egui::Ui) {
        ui.add_space(32.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("No Repeater tabs")
                    .size(16.0)
                    .strong()
                    .color(theme::text_muted()),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Right-click an exchange in Proxy > HTTP history and choose Send to \
                     Repeater, or start with a blank tab.",
                )
                .color(theme::text_muted()),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Go to Proxy history").clicked() {
                    self.main_tab = MainTab::Proxy;
                    self.proxy_section = ProxySection::HttpHistory;
                }
                if ui.button("New blank tab").clicked() {
                    self.new_repeater_tab();
                }
            });
        });
    }

    fn repeater_toolbar(&mut self, ui: &mut egui::Ui) {
        let index = self.repeater_active;
        let mut send = false;

        // Reserve both rows before egui clips the first frame of a new tab.
        let row = ui.spacing().interact_size.y;
        egui::Panel::top(REPEATER_TOOLBAR_ID)
            .min_size(8.0 + row.max(24.0) + ui.spacing().item_spacing.y + row)
            .frame(
                egui::Frame::NONE
                    .fill(theme::surface_alt())
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ui, |ui| {
                let tab = &mut self.repeater_tabs[index];
                ui.horizontal(|ui| {
                    let send_button = egui::Button::new(
                        RichText::new("Send")
                            .strong()
                            .color(theme::on_accent()),
                    )
                    .fill(theme::accent_strong())
                    .stroke(Stroke::new(1.0, theme::accent_strong()))
                    .min_size(egui::vec2(60.0, 24.0));
                    if ui
                        .add_enabled(tab.pending.is_none(), send_button)
                        .on_hover_text("Send the edited request (Ctrl+Enter)")
                        .on_disabled_hover_text("Waiting for the current response")
                        .clicked()
                    {
                        send = true;
                    }

                    ui.add_space(4.0);
                    ui.label(RichText::new("Target").small().color(theme::text_muted()));
                    egui::ComboBox::from_id_salt(("perseid.repeater.scheme", tab.id))
                        .width(70.0)
                        .selected_text(&tab.scheme)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut tab.scheme, "https".to_string(), "https");
                            ui.selectable_value(&mut tab.scheme, "http".to_string(), "http");
                        });
                    ui.add(
                        TextEdit::singleline(&mut tab.host)
                            .desired_width(280.0)
                            .hint_text("host[:port]"),
                    )
                    .on_hover_text(
                        "Connection target for origin-form requests. The Host header in the request is preserved for virtual-host testing.",
                    );

                    ui.separator();
                    if let Some(since) = tab.pending_since {
                        ui.spinner();
                        ui.label(
                            RichText::new(format!(
                                "Sending… {}",
                                view::format_duration(since.elapsed())
                            ))
                            .small()
                            .color(theme::text_muted()),
                        );
                    } else if let Some(error) = &tab.error {
                        ui.add(
                            egui::Label::new(RichText::new(error).small().color(theme::red()))
                                .truncate(),
                        )
                        .on_hover_text(error);
                    } else if let Some(reply) = &tab.response {
                        ui.colored_label(
                            view::status_class_color(reply.status),
                            RichText::new(repeater_status_text(reply.status, &reply.reason)).strong(),
                        );
                        ui.label(
                            RichText::new(view::format_duration(reply.duration))
                                .small()
                                .color(theme::text_muted()),
                        );
                        ui.label(
                            RichText::new(view::human_bytes(reply.size))
                                .small()
                                .color(theme::text_muted()),
                        );
                    } else {
                        ui.label(
                            RichText::new("Edit the request, then Send.")
                                .small()
                                .color(theme::text_muted()),
                        );
                    }
                });
                destination_preview(ui, tab, self.scope_enforce, &self.scope);
            });

        if send {
            self.send_active_repeater();
        }
    }

    fn repeater_editor(&mut self, ui: &mut egui::Ui) {
        let index = self.repeater_active;
        let default_width = (ui.available_width() * 0.5).max(260.0);

        egui::Panel::left(REPEATER_REQUEST_ID)
            .resizable(true)
            .default_size(default_width)
            .min_size(180.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::surface())
                    .inner_margin(egui::Margin::same(5)),
            )
            .show(ui, |ui| {
                let tab = &mut self.repeater_tabs[index];
                request_editor(ui, tab);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(theme::surface())
                    .inner_margin(egui::Margin::same(5)),
            )
            .show(ui, |ui| {
                let tab = &mut self.repeater_tabs[index];
                response_pane(ui, tab);
            });
    }

    fn websocket_repeater_view(&mut self, ui: &mut egui::Ui) {
        let index = self.repeater_active;
        let connection_id = self.repeater_tabs[index]
            .websocket
            .as_ref()
            .unwrap()
            .connection_id;
        let open = self.proxy.as_ref().is_some_and(|proxy| {
            self.repeater_tabs[index]
                .websocket
                .as_ref()
                .unwrap()
                .live_connection_id
                .is_some_and(|id| proxy.websocket_is_open(id))
        });
        if open {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        let mut send = false;
        let send_limit = self.intercept_limit;
        egui::Panel::top(REPEATER_TOOLBAR_ID).show(ui, |ui| {
            let tab = &mut self.repeater_tabs[index];
            let ws = tab.websocket.as_mut().unwrap();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(open && !ws.truncated, egui::Button::new("Send"))
                    .on_hover_text("Queue this message on the existing connection (Ctrl+Enter)")
                    .clicked()
                {
                    send = true;
                }
                egui::ComboBox::from_id_salt(("ws.direction", tab.id))
                    .selected_text(view::websocket_direction_text(ws.direction))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut ws.direction,
                            WebSocketDirection::ToServer,
                            "To server",
                        );
                        ui.selectable_value(
                            &mut ws.direction,
                            WebSocketDirection::ToClient,
                            "To client",
                        );
                    });
                ui.label(format!("WebSocket {} · {}", ws.connection_id, ws.url));
                ui.colored_label(
                    if open { theme::green() } else { theme::red() },
                    if open { "Open" } else { "Closed" },
                );
                ui.label(
                    RichText::new("Live tab · not saved in project")
                        .small()
                        .color(theme::text_muted()),
                );
            });
            if ws.truncated {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        theme::amber(),
                        "Capture is incomplete. Review the draft before sending.",
                    );
                    if ui.button("Use captured prefix").clicked() {
                        ws.truncated = false;
                    }
                });
            }
            if let Some(error) = &tab.error {
                ui.colored_label(theme::red(), error);
            } else if let Some(note) = &tab.note {
                ui.label(note);
            }
        });

        egui::Panel::left(REPEATER_REQUEST_ID)
            .resizable(true)
            .default_size((ui.available_width() * 0.5).max(260.0))
            .min_size(180.0)
            .show(ui, |ui| {
                let tab = &mut self.repeater_tabs[index];
                let ws = tab.websocket.as_mut().unwrap();
                ui.label(match ws.opcode {
                    WebSocketOpcode::Text => "Text message",
                    WebSocketOpcode::Binary => "Binary message (hex bytes)",
                });
                super::message_view::invisible_toggle(ui, ws.opcode == WebSocketOpcode::Text);
                super::message_view::message_editor_with_limit(
                    ui,
                    tab.id,
                    &mut ws.draft,
                    match ws.opcode {
                        WebSocketOpcode::Text => send_limit,
                        WebSocketOpcode::Binary => send_limit.saturating_mul(3),
                    },
                    ws.opcode == WebSocketOpcode::Text,
                );
            });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Connection history");
            let selected = &mut self.repeater_tabs[index]
                .websocket
                .as_mut()
                .unwrap()
                .selected_message;
            egui::ScrollArea::vertical()
                .id_salt(("ws.repeater.history", index))
                .max_height(160.0)
                .show(ui, |ui| {
                    for item in self
                        .websocket_history
                        .iter()
                        .filter(|item| item.connection.id == connection_id)
                    {
                        let label = format!(
                            "#{}  {}  {}  {}",
                            item.number,
                            view::websocket_direction_text(item.direction),
                            view::websocket_opcode_text(item.opcode),
                            view::human_bytes(item.payload.total_len())
                        );
                        if ui
                            .selectable_label(*selected == Some(item.id), label)
                            .clicked()
                        {
                            *selected = Some(item.id);
                        }
                    }
                });
            ui.separator();
            let tab = &mut self.repeater_tabs[index];
            if let Some(item) = tab
                .websocket
                .as_ref()
                .unwrap()
                .selected_message
                .and_then(|id| self.websocket_history.get(id))
            {
                super::message_view::message_tabs(ui, &mut tab.response_view);
                let views = view::websocket_message_views(item);
                message_text(
                    ui,
                    tab.id,
                    MessagePane::Response,
                    tab.response_view,
                    super::message_view::message_view_text(&views, tab.response_view),
                );
            } else {
                empty_state(
                    ui,
                    "No message selected",
                    "Select a message from the connection history.",
                );
            }
        });
        if send {
            self.send_websocket_repeater();
        }
    }

    fn send_websocket_repeater(&mut self) {
        let tab = &mut self.repeater_tabs[self.repeater_active];
        let ws = tab.websocket.as_ref().unwrap();
        let payload = if ws.truncated {
            Err("Confirm the incomplete captured message before sending".to_string())
        } else {
            match ws.opcode {
                WebSocketOpcode::Text => Ok(ws.draft.as_bytes().to_vec()),
                WebSocketOpcode::Binary => parse_hex_bytes(&ws.draft),
            }
        };
        let result = payload.and_then(|payload| {
            self.proxy
                .as_ref()
                .ok_or_else(|| "Proxy is stopped".to_string())?
                .send_websocket_message(
                    ws.live_connection_id
                        .ok_or_else(|| "WebSocket connection is not open".to_string())?,
                    ws.direction,
                    ws.opcode,
                    payload,
                )
                .map_err(|err| err.to_string())
        });
        match result {
            Ok(()) => {
                tab.error = None;
                tab.note = Some("Queued; delivery is not guaranteed.".to_string());
            }
            Err(error) => {
                tab.note = None;
                tab.error = Some(error);
            }
        }
    }

    fn new_repeater_tab(&mut self) {
        let id = self.repeater_next_tab;
        self.repeater_next_tab += 1;
        self.repeater_tabs.push(RepeaterTab::new(id));
        self.repeater_active = self.repeater_tabs.len() - 1;
    }

    fn close_repeater_tab(&mut self, index: usize) {
        let len = self.repeater_tabs.len();
        if index >= len {
            return;
        }
        self.repeater_tabs.remove(index);
        self.repeater_active = tab_index_after_close(len, self.repeater_active, index);
    }

    fn ensure_repeater(&mut self) -> Result<(), String> {
        if self.repeater.is_some() {
            return Ok(());
        }
        let config = RepeaterConfig {
            cookie_jar: Some(self.cookie_jar.clone()),
            capture_limit: self.capture_limit,
            timeout: DEFAULT_REPEATER_TIMEOUT,
            extra_roots_pem: Vec::new(),
            notify: Some(self.notify.clone()),
        };
        match Repeater::start(config) {
            Ok(repeater) => {
                self.repeater = Some(repeater);
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    pub(super) fn send_active_repeater(&mut self) {
        let index = self.repeater_active;
        if self
            .repeater_tabs
            .get(index)
            .is_some_and(|tab| tab.websocket.is_some())
        {
            self.send_websocket_repeater();
            return;
        }
        let Some(tab) = self.repeater_tabs.get(index) else {
            return;
        };
        if tab.pending.is_some() {
            return;
        }

        let body =
            match super::replay_body::bytes(&tab.request, tab.body_escaped, tab.body_incomplete) {
                Ok(body) => body,
                Err(error) => {
                    self.repeater_tabs[index].response = None;
                    self.repeater_tabs[index].error = Some(error);
                    return;
                }
            };
        let (head, _) = split_raw_request(&tab.request);
        let request = match RepeaterRequest::parse(head, body, &tab.scheme, &tab.host) {
            Ok(request) => request,
            Err(err) => {
                let tab = &mut self.repeater_tabs[index];
                tab.response = None;
                tab.error = Some(err.to_string());
                return;
            }
        };

        // Recheck at admission, including keyboard sends and changes to
        // scope while an existing engine is running or the proxy is stopped.
        match request
            .uri
            .parse()
            .ok()
            .and_then(|uri| replay_destination(&uri, self.scope_enforce, &self.scope))
        {
            Some((destination, ReplayScope::Blocked)) => {
                self.repeater_tabs[index].error = Some(format!(
                    "Not sent. {destination} is outside the enforced scope. Review Target > Scope."
                ));
                return;
            }
            None => {
                self.repeater_tabs[index].error =
                    Some("Not sent. Could not determine the connection destination.".into());
                return;
            }
            Some(_) => {}
        }

        if let Err(err) = self.ensure_repeater() {
            let tab = &mut self.repeater_tabs[index];
            tab.response = None;
            tab.error = Some(err);
            return;
        }

        let result = self
            .repeater
            .as_ref()
            .expect("Repeater was just started")
            .send(request);

        let tab = &mut self.repeater_tabs[index];
        match result {
            Ok(id) => {
                tab.error = None;
                tab.response = None;
                tab.pending = Some(id);
                tab.pending_since = Some(Instant::now());
            }
            Err(err) => {
                let closed = matches!(err, RepeaterError::Closed);
                tab.response = None;
                tab.error = Some(err.to_string());
                // A closed job channel means the worker is gone even if the
                // runtime thread is still winding down. Drop the handle so the
                // next Send can start a fresh engine.
                if closed {
                    self.repeater = None;
                }
            }
        }
    }
}

pub(super) fn parse_hex_bytes(text: &str) -> Result<Vec<u8>, String> {
    let digits: String = text
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    if !digits.is_ascii() || !digits.len().is_multiple_of(2) {
        return Err("Enter an even number of hexadecimal digits".to_string());
    }
    digits
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let digit = |byte: u8| {
                (byte as char)
                    .to_digit(16)
                    .ok_or_else(|| "Invalid hexadecimal digit".to_string())
            };
            Ok(((digit(pair[0])? << 4) | digit(pair[1])?) as u8)
        })
        .collect()
}

fn destination_preview(
    ui: &mut egui::Ui,
    tab: &RepeaterTab,
    enforce: bool,
    rules: &BTreeSet<String>,
) {
    let preview = RepeaterRequest::preview_uri(&tab.request, &tab.scheme, &tab.host)
        .ok()
        .and_then(|uri| replay_destination(&uri, enforce, rules));
    if let Some((destination, scope)) = preview {
        let (status, color) = match scope {
            ReplayScope::Off => ("Scope blocking off", theme::text_muted()),
            ReplayScope::Unrestricted => ("Empty scope allows every host", theme::amber()),
            ReplayScope::InScope => ("In scope", theme::green()),
            ReplayScope::Blocked => ("Blocked by scope", theme::red()),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(status).small().strong().color(color));
            ui.separator();
            ui.add(
                egui::Label::new(RichText::new(format!("Destination  {destination}")).small())
                    .truncate(),
            )
            .on_hover_text(destination);
        });
    } else {
        ui.label(
            RichText::new("Check the request and target to see the destination.")
                .small()
                .color(theme::text_muted()),
        );
    }
}

fn request_editor(ui: &mut egui::Ui, tab: &mut RepeaterTab) {
    let before = tab.body_incomplete.then(|| tab.request.clone());
    ui.horizontal(|ui| {
        ui.label(RichText::new("Request").strong().color(theme::text()));
        ui.label(
            RichText::new(if tab.body_escaped {
                "editable raw message · body: \\xNN bytes, \\\\ backslash"
            } else {
                "editable raw message"
            })
            .small()
            .color(theme::text_muted()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new("Ctrl+Enter sends")
                    .small()
                    .color(theme::text_muted()),
            );
        });
    });
    if let Some(note) = &tab.note {
        ui.add_space(2.0);
        ui.label(RichText::new(note).small().color(theme::amber()));
    }
    ui.add_space(2.0);
    ui.separator();
    ui.add_space(2.0);

    super::message_view::invisible_toggle(ui, true);
    if super::message_view::message_editor(
        ui,
        tab.id,
        MessagePane::Request,
        MessageView::Raw,
        &mut tab.request,
    ) {
        // The toolbar is drawn first. Refresh it even if typing stops here.
        ui.ctx().request_repaint();
    }
    if let Some(before) = before {
        super::replay_body::edited(&before, &tab.request, &mut tab.body_incomplete);
        if !tab.body_incomplete {
            tab.legacy_body = None;
        }
    }
}

fn response_pane(ui: &mut egui::Ui, tab: &mut RepeaterTab) {
    ui.horizontal(|ui| {
        let title = if tab.response.is_some() && tab.error.is_some() {
            "Previous response"
        } else {
            "Response"
        };
        ui.label(RichText::new(title).strong().color(theme::text()));
        if tab.pending.is_some() {
            ui.spinner();
            ui.label(
                RichText::new("waiting for the origin")
                    .small()
                    .color(theme::text_muted()),
            );
        } else if let Some(reply) = &tab.response {
            ui.colored_label(
                view::status_class_color(reply.status),
                RichText::new(repeater_status_text(reply.status, &reply.reason)).strong(),
            );
            ui.label(
                RichText::new(view::format_duration(reply.duration))
                    .small()
                    .color(theme::text_muted()),
            );
            ui.label(
                RichText::new(view::human_bytes(reply.size))
                    .small()
                    .color(theme::text_muted()),
            );
        } else if let Some(error) = &tab.error {
            ui.add(egui::Label::new(RichText::new(error).small().color(theme::red())).truncate())
                .on_hover_text(error);
        } else {
            ui.label(
                RichText::new("No response yet")
                    .small()
                    .color(theme::text_muted()),
            );
        }
    });
    super::message_view::message_tabs(ui, &mut tab.response_view);

    if let Some(reply) = &tab.response
        && (reply.truncated || !reply.body_complete || reply.body_error.is_some())
    {
        let mut notes = Vec::new();
        if reply.truncated {
            notes.push("response body truncated at the capture limit".to_string());
        }
        if !reply.body_complete {
            notes.push("response body did not finish".to_string());
        }
        if let Some(error) = &reply.body_error {
            notes.push(error.clone());
        }
        ui.label(
            RichText::new(notes.join(" · "))
                .small()
                .color(theme::amber()),
        );
    }

    ui.add_space(2.0);
    ui.separator();
    ui.add_space(2.0);

    if let Some(reply) = &tab.response {
        let text = match tab.response_view {
            MessageView::Pretty => &reply.views.pretty,
            MessageView::Raw => &reply.views.raw,
            MessageView::Hex => &reply.views.hex,
        };
        message_text(ui, tab.id, MessagePane::Response, tab.response_view, text);
    } else if tab.pending.is_some() {
        empty_state(
            ui,
            "Waiting for the response",
            "The edited request has been sent directly to the target.",
        );
    } else if let Some(error) = &tab.error {
        empty_state(ui, "Request failed", error);
    } else {
        empty_state(
            ui,
            "No response yet",
            "Click Send to replay the request. The response will appear here.",
        );
    }
}

fn repeater_status_text(status: u16, reason: &str) -> String {
    if reason.is_empty() {
        status.to_string()
    } else {
        format!("{status} {reason}")
    }
}

impl PerseidApp {
    pub(super) fn persisted_repeater_active(&self) -> usize {
        self.repeater_tabs
            .iter()
            .take(self.repeater_active)
            .filter(|tab| tab.websocket.is_none())
            .count()
    }

    pub(super) fn repeater_workspace(&self) -> Vec<RepeaterWorkspace> {
        self.repeater_tabs
            .iter()
            .filter(|tab| tab.websocket.is_none())
            .map(|tab| RepeaterWorkspace {
                id: tab.id,
                title: tab.title.clone(),
                scheme: tab.scheme.clone(),
                host: tab.host.clone(),
                request: tab.request.clone(),
                preserved_body: tab.legacy_body.clone(),
                body_escaped: tab.body_escaped,
                body_incomplete: tab.body_incomplete,
                note: tab.note.clone(),
                response: tab
                    .response
                    .as_ref()
                    .map(|response| RepeaterResponseWorkspace {
                        views: (&response.views).into(),
                        status: response.status,
                        reason: response.reason.clone(),
                        duration_ms: u64::try_from(response.duration.as_millis())
                            .unwrap_or(u64::MAX),
                        size: response.size,
                        truncated: response.truncated,
                        body_complete: response.body_complete,
                        body_error: response.body_error.clone(),
                    }),
                error: tab.error.clone(),
                response_view: tab.response_view.into(),
            })
            .collect()
    }

    pub(super) fn apply_repeater_workspace(&mut self, tabs: &[RepeaterWorkspace], active: usize) {
        self.repeater_tabs.clear();
        let mut next_id = 1;
        for workspace in tabs {
            let id = workspace.id.max(next_id);
            next_id = id.saturating_add(1).max(next_id.saturating_add(1));
            let mut tab = RepeaterTab::new(id);
            tab.title = workspace.title.clone();
            tab.scheme = workspace.scheme.clone();
            tab.host = workspace.host.clone();
            tab.request = workspace.request.clone();
            tab.body_escaped = workspace.body_escaped;
            tab.body_incomplete = workspace.body_incomplete;
            let imported = super::replay_body::inline(
                workspace.preserved_body.as_ref(),
                &mut tab.request,
                &mut tab.body_escaped,
                &mut tab.body_incomplete,
                false,
            );
            tab.legacy_body = (!imported)
                .then(|| workspace.preserved_body.clone())
                .flatten();
            tab.note = workspace.note.clone();
            tab.response = workspace.response.as_ref().map(|response| RepeaterReply {
                views: (&response.views).into(),
                status: response.status,
                reason: response.reason.clone(),
                duration: Duration::from_millis(response.duration_ms),
                size: response.size,
                truncated: response.truncated,
                body_complete: response.body_complete,
                body_error: response.body_error.clone(),
            });
            tab.error = workspace.error.clone();
            tab.response_view = workspace.response_view.into();
            self.repeater_tabs.push(tab);
        }
        self.repeater_active = active.min(self.repeater_tabs.len().saturating_sub(1));
        self.repeater_next_tab = next_id;
    }
}

/// Active tab index after the tab at `index` is removed from `len` tabs.
///
/// Removing a tab before the active one shifts it left; removing the active
/// tab selects the nearest remaining tab to the right, or the last one.
fn tab_index_after_close(len: usize, active: usize, index: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    if active > index {
        active - 1
    } else if active >= len - 1 {
        len - 2
    } else {
        active
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{HistoryItem, Phase};
    use crate::proxy::{CapturedBody, RequestInfo};
    use std::time::SystemTime;

    #[test]
    fn scope_preview_uses_the_connection_host_and_omits_private_uri_parts() {
        let rules = BTreeSet::from(["example.test:443".into(), "[::1]".into()]);
        for (target, line, host, expected, scope) in [
            (
                "api.example.test:8080",
                "/",
                "other.test",
                "http://api.example.test:8080",
                ReplayScope::InScope,
            ),
            (
                "other.test",
                "/",
                "example.test",
                "http://other.test",
                ReplayScope::Blocked,
            ),
            (
                "",
                "/",
                "[::1]:9000",
                "http://[::1]:9000",
                ReplayScope::InScope,
            ),
            (
                "example.test",
                "https://[::2]:443/",
                "example.test",
                "https://[::2]:443",
                ReplayScope::Blocked,
            ),
            (
                "other.test",
                "https://example.test/path?secret",
                "other.test",
                "https://example.test",
                ReplayScope::InScope,
            ),
            (
                "example.test",
                "http://example.test:secret@other.test/path?q=secret",
                "example.test",
                "http://other.test",
                ReplayScope::Blocked,
            ),
        ] {
            let raw = format!("GET {line} HTTP/1.1\r\nHost: {host}\r\n\r\n");
            let uri = RepeaterRequest::preview_uri(&raw, "http", target).unwrap();
            assert_eq!(
                replay_destination(&uri, true, &rules),
                Some((expected.into(), scope))
            );
        }
    }

    #[test]
    fn preview_distinguishes_disabled_blocking_from_unrestricted_scope() {
        let mut tab = RepeaterTab::new(1);
        tab.host = "lab.test".into();
        let ctx = egui::Context::default();
        for (enforce, expected) in [
            (false, "Scope blocking off"),
            (true, "Empty scope allows every host"),
        ] {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                destination_preview(ui, &tab, enforce, &BTreeSet::new());
            });
            let visible = output.shapes.iter().any(|shape| {
                matches!(
                    &shape.shape, egui::Shape::Text(text) if text.galley.text() == expected
                )
            });
            output.drop_without_applying_deltas();
            assert!(visible, "missing {expected}");
        }
    }

    #[test]
    fn blocked_repeater_preserves_restored_draft_and_response_without_starting_engine() {
        let mut app = PerseidApp::test_app();
        app.scope_enforce = true;
        app.scope.insert("allowed.test".into());
        let mut tab = RepeaterTab::new(1);
        tab.host = "allowed.test".into();
        tab.request =
            "POST http://blocked.test/private?token=secret HTTP/1.1\nHost: allowed.test\n\ndraft"
                .into();
        app.repeater_tabs.push(tab);
        let mut saved = app.repeater_workspace();
        saved[0].response = Some(RepeaterResponseWorkspace {
            status: 201,
            ..Default::default()
        });
        app.apply_repeater_workspace(&saved, 0);
        app.main_tab = MainTab::Repeater;
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            app.keyboard(ui.ctx());
            app.repeater_view(ui);
        });
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        assert!(app.repeater.is_none());
        let tab = &app.repeater_tabs[0];
        assert!(!tab.is_pending());
        assert_eq!(tab.request, saved[0].request);
        assert_eq!(tab.response_status(), Some(201));
        let error = tab.error.as_deref().unwrap();
        assert!(error.contains("http://blocked.test is outside the enforced scope"));
        assert!(!error.contains("secret"));
        for label in [
            "Blocked by scope",
            "Destination  http://blocked.test",
            "Previous response",
        ] {
            assert!(
                labels.iter().any(|text| text == label),
                "missing {label} in {labels:?}"
            );
        }
    }

    #[test]
    fn repeater_rechecks_scope_before_each_loopback_send_with_proxy_stopped() {
        use std::io::{ErrorKind, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let mut app = PerseidApp::test_app();
        assert!(app.proxy.is_none());
        let mut tab = RepeaterTab::new(1);
        tab.scheme = "http".into();
        tab.host = address;
        tab.request = "GET / HTTP/1.1\nHost: virtual.test\n\n".into();
        app.repeater_tabs.push(tab);
        app.scope_enabled = true;

        for (enforce, rule, blocked) in [
            (true, Some("virtual.test"), true),
            (false, Some("virtual.test"), false),
            (true, Some("virtual.test"), true),
            (true, None, false),
            (true, Some("127.0.0.1:1"), false),
        ] {
            app.scope_enforce = enforce;
            app.scope = rule.into_iter().map(String::from).collect();
            let previous = app.repeater_tabs[0].response_status();
            app.send_active_repeater();
            if blocked {
                let tab = &app.repeater_tabs[0];
                assert!(
                    tab.error
                        .as_deref()
                        .unwrap()
                        .contains("outside the enforced scope")
                );
                assert!(!tab.is_pending());
                assert_eq!(tab.response_status(), previous);
                assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
                continue;
            }
            assert!(app.repeater_tabs[0].is_pending());
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.repeater_tabs[0].is_pending() {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        let mut head = Vec::new();
                        while !head.ends_with(b"\r\n\r\n") {
                            let mut byte = [0];
                            stream.read_exact(&mut byte).unwrap();
                            head.push(byte[0]);
                        }
                        stream
                            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                            .unwrap();
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                    Err(err) => panic!("{err}"),
                }
                app.drain_repeater_results();
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(app.repeater_tabs[0].response_status(), Some(204));
            assert!(app.repeater_tabs[0].error.is_none());
        }
    }

    #[test]
    fn binary_replay_hex_is_strict_and_preserves_bytes() {
        assert_eq!(parse_hex_bytes("00 ff\nA5").unwrap(), vec![0, 255, 165]);
        assert!(parse_hex_bytes("0").is_err());
        assert!(parse_hex_bytes("gg").is_err());
        assert!(parse_hex_bytes("é").is_err());
    }

    #[test]
    fn websocket_tabs_on_one_connection_keep_independent_editor_cursors() {
        use egui::text::{CCursor, CCursorRange};
        use egui::text_edit::TextEditState;

        let ctx = egui::Context::default();
        let mut app = PerseidApp::test_app();
        app.repeater_tabs = [11, 12]
            .into_iter()
            .map(|id| {
                let mut tab = RepeaterTab::new(id);
                tab.websocket = Some(WebSocketReplay {
                    connection_id: 7,
                    live_connection_id: None,
                    url: "ws://example.com/".into(),
                    direction: WebSocketDirection::ToServer,
                    opcode: WebSocketOpcode::Text,
                    draft: "abcdef".into(),
                    selected_message: None,
                    truncated: false,
                });
                tab
            })
            .collect();
        let frame = |app: &mut PerseidApp, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 500.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| app.websocket_repeater_view(ui),
            )
        };
        let mut editors = Vec::new();
        for index in 0..2 {
            app.repeater_active = index;
            let output = frame(&mut app, vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(shape) if shape.galley.job.text == "abcdef" => {
                        Some(shape.pos + egui::vec2(2.0, 5.0))
                    }
                    _ => None,
                })
                .expect("draft must be visible");
            output.drop_without_applying_deltas();
            for pressed in [true, false] {
                frame(
                    &mut app,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                )
                .drop_without_applying_deltas();
            }
            let id = ctx.memory(|memory| memory.focused()).unwrap();
            let mut state = TextEditState::load(&ctx, id).unwrap();
            let range = CCursorRange::one(CCursor::new(index + 1));
            state.cursor.set_char_range(Some(range));
            state.store(&ctx, id);
            editors.push((id, range));
        }
        assert_ne!(editors[0].0, editors[1].0);
        for (index, (id, range)) in editors.into_iter().enumerate() {
            app.repeater_active = index;
            frame(&mut app, vec![]).drop_without_applying_deltas();
            let state = TextEditState::load(&ctx, id).unwrap();
            assert_eq!(state.cursor.char_range(), Some(range));
        }
    }

    #[test]
    fn websocket_replay_seeds_binary_and_is_not_persisted_as_http() {
        let item = crate::websocket_history::WebSocketMessageItem {
            id: 42,
            number: 3,
            timestamp: SystemTime::now(),
            connection: crate::proxy::WebSocketConnectionInfo {
                id: 7,
                url: "ws://example.com/".into(),
                host: "example.com".into(),
                tls: false,
                listener_port: 8080,
                protocol: None,
            },
            direction: WebSocketDirection::ToServer,
            opcode: WebSocketOpcode::Binary,
            payload: CapturedBody::from_bytes(vec![0, 255]),
        };
        let mut app = PerseidApp::test_app();
        app.websocket_live_ids.insert(item.id, 123);
        app.send_websocket_to_repeater(&item);
        let ws = app
            .repeater_tabs
            .last()
            .unwrap()
            .websocket
            .as_ref()
            .unwrap();
        assert_eq!(ws.draft, "00 ff");
        assert_eq!(ws.connection_id, 7);
        assert_eq!(ws.live_connection_id, Some(123));
        assert!(!ws.truncated);
        assert!(app.repeater_workspace().is_empty());
        app.websocket_history
            .apply(crate::proxy::ProxyEvent::WebSocketMessage {
                id: item.id,
                timestamp: item.timestamp,
                connection: item.connection.clone(),
                direction: item.direction,
                opcode: item.opcode,
                payload: item.payload.clone(),
            });
        let ctx = egui::Context::default();
        for selected in [Some(item.id), None] {
            app.repeater_tabs[app.repeater_active]
                .websocket
                .as_mut()
                .unwrap()
                .selected_message = selected;
            ctx.run_ui(egui::RawInput::default(), |ui| {
                app.websocket_repeater_view(ui)
            })
            .drop_without_applying_deltas();
        }
        app.send_active_repeater();
        assert_eq!(
            app.repeater_tabs.last().unwrap().error.as_deref(),
            Some("Proxy is stopped")
        );
        let ws = app.repeater_tabs[app.repeater_active]
            .websocket
            .as_mut()
            .unwrap();
        ws.truncated = true;
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.websocket_repeater_view(ui)
        })
        .drop_without_applying_deltas();
        app.send_active_repeater();
        assert_eq!(
            app.repeater_tabs[app.repeater_active].error.as_deref(),
            Some("Confirm the incomplete captured message before sending")
        );
        let ws = app.repeater_tabs[app.repeater_active]
            .websocket
            .as_mut()
            .unwrap();
        ws.truncated = false;
        ws.draft = "gg".into();
        app.send_active_repeater();
        assert!(app.repeater_tabs[app.repeater_active].error.is_some());
    }

    fn history_item(
        number: u64,
        method: &str,
        path: &str,
        scheme: &str,
        body: Vec<u8>,
    ) -> HistoryItem {
        HistoryItem {
            id: number,
            number,
            timestamp: SystemTime::now(),
            request: RequestInfo {
                method: method.to_string(),
                uri: format!("{scheme}://example.com{path}"),
                scheme: scheme.to_string(),
                host: "example.com".to_string(),
                path: path.to_string(),
                version: "HTTP/1.1".to_string(),
                headers: Vec::new(),
            },
            request_body: CapturedBody::from_bytes(body),
            response: None,
            phase: Phase::InFlight,
        }
    }

    #[test]
    fn request_editor_remains_editable_with_shared_message_view() {
        let ctx = egui::Context::default();
        let mut tab = RepeaterTab::new(1);
        tab.request = "hello".into();
        let run = |tab: &mut RepeaterTab, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 400.0),
                )),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| request_editor(ui, tab))
                .drop_without_applying_deltas();
        };
        run(&mut tab, vec![]);
        let pos = egui::pos2(55.0, 75.0);
        run(&mut tab, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            run(
                &mut tab,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        run(&mut tab, vec![egui::Event::Text("!".into())]);
        assert!(
            tab.request.contains('!'),
            "request editor must accept edits"
        );
    }

    #[test]
    fn splits_lf_and_crlf_request_bodies() {
        assert_eq!(
            split_raw_request("POST / HTTP/1.1\r\n\r\nhello"),
            ("POST / HTTP/1.1\r\n\r\n", "hello")
        );
        assert_eq!(
            split_raw_request("POST / HTTP/1.1\n\nhello"),
            ("POST / HTTP/1.1\n\n", "hello")
        );
        assert_eq!(split_raw_request("GET / HTTP/1.1"), ("GET / HTTP/1.1", ""));
    }

    #[test]
    fn seeding_from_history_keeps_the_wire_request_and_a_path_title() {
        let item = history_item(7, "GET", "/search?q=1", "https", Vec::new());
        let tab = RepeaterTab::from_history(1, &item);
        assert_eq!(tab.title, "#7 GET /search");
        assert_eq!(tab.scheme, "https");
        assert_eq!(tab.host, "example.com");
        assert_eq!(tab.request, view::replay_request_head(&item));
        assert!(tab.note.is_none());
    }

    #[test]
    fn seeding_from_history_defaults_an_empty_scheme_to_http() {
        let item = history_item(1, "GET", "/", "", Vec::new());
        let tab = RepeaterTab::from_history(1, &item);
        assert_eq!(tab.scheme, "http");
    }

    #[test]
    fn seeding_from_history_truncates_long_titles() {
        let path = format!("/{}", "a".repeat(80));
        let item = history_item(3, "GET", &path, "https", Vec::new());
        let tab = RepeaterTab::from_history(1, &item);
        assert_eq!(tab.title.chars().count(), 56);
        assert!(tab.title.ends_with("..."));
    }

    #[test]
    fn seeding_from_history_keeps_binary_bodies_inside_the_editor() {
        let item = history_item(1, "POST", "/upload", "https", vec![0xff, 0x00]);
        let tab = RepeaterTab::from_history(1, &item);
        assert!(tab.request.ends_with("\\xFF\0"));
        assert!(tab.request_views().hex.contains("ff"));
        assert_eq!(tab.request_body_bytes(), vec![0xff, 0x00]);
        assert!(tab.body_escaped);
    }

    #[test]
    fn binary_and_incomplete_editor_has_no_body_replacement_controls() {
        let ctx = egui::Context::default();
        let item = history_item(1, "POST", "/upload", "https", vec![255]);
        let mut tab = RepeaterTab::from_history(1, &item);
        tab.body_incomplete = true;
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| request_editor(ui, &mut tab),
        );
        assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.job.text.contains("Preserved captured body")
                || text.galley.job.text.contains("Replace captured body")
                || text.galley.job.text.contains("Use captured prefix")
        )));
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.job.text.contains("\\xFF")
        )));
        assert!(tab.body_incomplete);
        output.drop_without_applying_deltas();
    }

    #[test]
    fn closing_a_tab_selects_the_nearest_remaining_tab() {
        // Removing a tab before the active one shifts the selection left.
        assert_eq!(tab_index_after_close(3, 2, 0), 1);
        // Removing a tab after the active one keeps the selection.
        assert_eq!(tab_index_after_close(3, 0, 2), 0);
        // Removing the active last tab selects the previous one.
        assert_eq!(tab_index_after_close(3, 2, 2), 1);
        // Removing the active middle tab selects the tab that follows it.
        assert_eq!(tab_index_after_close(3, 1, 1), 1);
        // Removing the only tab resets the index.
        assert_eq!(tab_index_after_close(1, 0, 0), 0);
    }
}
