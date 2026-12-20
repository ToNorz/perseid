//! Local extension marketplace, manifest editor and manual runner.
mod engine;
mod history;
mod library;

use super::file_dialog::{FileDialog, FileDialogAction};
use super::widgets::{card, empty_state, page_pad, section_bar, section_tab};
use crate::{branding, theme};
use engine::{Extension, MAX_MANIFEST, MAX_TEXT};
pub(super) use history::HistoryInput;
use library::Library;

const KEY: &str = "perseid.extensions.v1";
const EXAMPLE: &str = r#"{
  "name": "Header audit",
  "description": "Show missing (0) and repeated headers in a header summary from HTTP history.",
  "steps": [{"json_pointer": "/header_counts"}, "pretty_json"]
}"#;

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Page {
    #[default]
    Marketplace,
    Installed,
    Custom,
    Run,
}

fn documentation_link(ui: &mut egui::Ui, page: Page) -> egui::Response {
    let section = if page == Page::Custom {
        "build-a-custom-extension"
    } else {
        "extensions"
    };
    let url = format!("{}/workbench.md#{section}", branding::DOCS_URL);
    let response = ui.hyperlink_to("Documentation on GitHub", &url);
    if ui.small_button("Copy link").clicked() {
        ui.ctx().copy_text(url);
    }
    response
}

#[derive(Default)]
pub(super) struct Extensions {
    library: Library,
    page: Page,
    filter: String,
    draft: Option<String>,
    browser: Option<FileDialog>,
    error: Option<String>,
    load_error: Option<String>,
    selected: Option<usize>,
    input: String,
    input_generation: u64,
    output: Option<String>,
}

impl Extensions {
    pub fn load(&mut self, storage: &dyn eframe::Storage) {
        if let Some(text) = storage.get_string(KEY) {
            match Library::restore(&text) {
                Ok(library) => self.library = library,
                Err(e) => {
                    self.load_error = Some(format!(
                        "Could not load installed extensions. Changes will be temporary. {e}"
                    ))
                }
            }
        }
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        if self.load_error.is_some() {
            return;
        }
        if let Some(text) = self.library.snapshot() {
            storage.set_string(KEY, text);
        } else {
            storage.remove_string(KEY);
        }
    }

    pub fn reset_workspace(&mut self) {
        // Separate egui undo histories when replacing input or switching projects.
        self.input_generation = self.input_generation.wrapping_add(1);
        self.input.clear();
        self.output = None;
        self.error = None;
        self.browser = None;
    }

    pub fn receive(&mut self, bytes: Vec<u8>) {
        self.reset_workspace();
        self.page = Page::Run;
        if bytes.len() > MAX_TEXT {
            self.error = Some("Message exceeds 256 KiB. Paste a smaller selection.".into());
        } else {
            match String::from_utf8(bytes) {
                Ok(text) => self.input = text,
                Err(_) => {
                    self.error =
                        Some("Message contains binary data. Paste UTF-8 text instead.".into())
                }
            }
        }
    }

    fn open(&mut self, index: usize) {
        self.selected = Some(index);
        self.output = None;
        self.error = None;
        self.page = Page::Run;
    }

    pub fn view(&mut self, ui: &mut egui::Ui) {
        section_bar(ui, "perseid.extensions.tabs", |ui| {
            for (page, title) in [
                (Page::Marketplace, "Marketplace"),
                (Page::Installed, "Installed"),
                (Page::Custom, "Custom"),
                (Page::Run, "Run"),
            ] {
                if section_tab(ui, self.page == page, title).clicked() {
                    self.page = page;
                    self.filter.clear();
                    self.error = None;
                    self.browser = None;
                }
            }
            ui.separator();
            documentation_link(ui, self.page);
        });
        page_pad(ui, |ui| {
            if let Some(error) = &self.load_error {
                ui.colored_label(theme::red(), error);
            }
            egui::ScrollArea::vertical()
                .id_salt(("extensions", self.page as u8))
                .show(ui, |ui| match self.page {
                    Page::Marketplace | Page::Installed => self.list(ui),
                    Page::Custom => self.custom(ui),
                    Page::Run => self.runner(ui),
                });
        });
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        let market = self.page == Page::Marketplace;
        ui.horizontal(|ui| {
            ui.heading(if market {
                "Featured extensions"
            } else {
                "Installed extensions"
            });
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Search extensions"));
        });
        ui.weak(if market {
            "Built into Perseid. Add a tool to run it locally on text or an HTTP history message."
        } else {
            "Enabled tools appear in Run. Removing a custom tool deletes its saved definition."
        });
        ui.add_space(6.0);
        let query = self.filter.trim().to_lowercase();
        let mut shown = 0;
        let mut open = None;
        let mut remove = None;
        for (i, entry) in self.library.0.iter_mut().enumerate() {
            if (market && entry.custom) || (!market && entry.enabled.is_none()) {
                continue;
            }
            if !entry.tool.name.to_lowercase().contains(&query)
                && !entry.tool.description.to_lowercase().contains(&query)
            {
                continue;
            }
            shown += 1;
            ui.push_id(i, |ui| {
                card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&entry.tool.name);
                        if entry.custom {
                            ui.weak("Custom");
                        }
                        if let Some(enabled) = &mut entry.enabled {
                            if market {
                                ui.colored_label(
                                    if *enabled {
                                        theme::green()
                                    } else {
                                        theme::gray()
                                    },
                                    if *enabled { "Installed" } else { "Disabled" },
                                );
                            } else {
                                if ui.checkbox(enabled, "Enabled").changed()
                                    && self.selected == Some(i)
                                {
                                    self.selected = None;
                                    self.output = None;
                                }
                                if ui.button("Remove").clicked() {
                                    remove = Some(i);
                                }
                            }
                            if *enabled && ui.button("Use").clicked() {
                                open = Some(i);
                            }
                        } else if ui.button("Add").clicked() {
                            entry.enabled = Some(true);
                        }
                        if ui.button("Customize").clicked() {
                            let mut tool = entry.tool.clone();
                            tool.name =
                                format!("{} copy", tool.name.chars().take(43).collect::<String>());
                            self.draft = serde_json::to_string_pretty(&tool).ok();
                            self.page = Page::Custom;
                            self.error = None;
                        }
                    });
                    if !entry.tool.description.is_empty() {
                        ui.weak(&entry.tool.description);
                    }
                })
            });
            ui.add_space(5.0);
        }
        if shown == 0 {
            if query.is_empty() {
                empty_state(
                    ui,
                    "No extensions installed",
                    "Add a tool from Marketplace or build one in Custom.",
                );
            } else {
                empty_state(ui, "No matches", "Try another search.");
            }
        }
        if let Some(i) = remove {
            self.library.remove(i);
            self.selected = None;
            self.output = None;
        } else if let Some(i) = open {
            self.open(i);
        }
    }

    fn custom(&mut self, ui: &mut egui::Ui) {
        if let Some(browser) = &mut self.browser {
            match browser.ui(ui, "Load JSON", &mut self.error) {
                FileDialogAction::Submit => match browser
                    .chosen_path()
                    .and_then(|path| engine::read_manifest(&path))
                {
                    Ok(text) => {
                        self.draft = Some(text);
                        self.browser = None;
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error),
                },
                FileDialogAction::Cancel => {
                    self.browser = None;
                    self.error = None;
                }
                FileDialogAction::None => {}
            }
            return;
        }
        ui.heading("Build an extension");
        ui.label("Paste JSON or load a file. Steps run in order on local text. Installed definitions are saved in app settings, so keep secrets out of them.");
        let draft = self.draft.get_or_insert_with(|| EXAMPLE.to_owned());
        ui.horizontal(|ui| {
            if ui.button("Load JSON…").clicked() {
                self.error = None;
                self.browser = Some(FileDialog::open_any_file(
                    std::env::current_dir().unwrap_or_default(),
                ));
            }
            if ui.button("Copy JSON").clicked() {
                ui.ctx().copy_text(draft.clone());
            }
            if ui.button("Reset example").clicked() {
                *draft = EXAMPLE.into();
                self.error = None;
            }
        });
        if editor(ui, "manifest", 0, draft, MAX_MANIFEST) {
            self.error = None;
        }
        let install = ui.button("Install extension").clicked();
        if let Some(error) = &self.error {
            ui.colored_label(theme::red(), error);
        }
        ui.separator();
        ui.strong("Available steps");
        ui.label("trim, headers, body_or_text, query_pairs, pretty_json, compact_json, base64_decode, base64_encode, unique_lines");
        ui.label(r#"{"header":"Content-Type"}   {"json_pointer":"/items/0"}   {"replace":{"find":"abc","with":"xyz"}}"#);
        ui.weak("Use 1–16 steps and a unique name. Maximum definition size is 16 KiB.");
        if install {
            match Extension::parse(draft).and_then(|tool| self.library.add(tool)) {
                Ok(index) => self.open(index),
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn runner(&mut self, ui: &mut egui::Ui) {
        let enabled = self
            .library
            .0
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.enabled == Some(true));
        let mut choice = self.selected;
        if let Some((first, _)) = enabled.clone().next() {
            let current = choice.unwrap_or(first);
            choice = Some(current);
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("extensions.tool")
                    .selected_text(&self.library.0[current].tool.name)
                    .show_ui(ui, |ui| {
                        for (i, entry) in enabled {
                            ui.selectable_value(&mut choice, Some(i), &entry.tool.name);
                        }
                    });
                if choice != self.selected {
                    self.selected = choice;
                    self.output = None;
                    if !self.input.is_empty() {
                        self.error = None;
                    }
                }
                let tool = &self.library.0[choice.unwrap_or(first)].tool;
                if ui.button("Run").clicked() {
                    self.error = None;
                    self.output = match tool.run(&self.input) {
                        Ok(text) => Some(text),
                        Err(error) => {
                            self.error = Some(error);
                            None
                        }
                    };
                }
            });
            ui.weak(&self.library.0[choice.unwrap_or(first)].tool.description);
        } else {
            ui.label("Add an extension from Marketplace or enable a tool in Installed. Your input will stay here.");
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::red(), error);
        }
        ui.horizontal(|ui| {
            ui.strong("Input");
            if ui.button("Clear").clicked() {
                self.reset_workspace();
            }
            ui.weak(
                "Paste up to 256 KiB of UTF-8 text or send a header summary from HTTP history.",
            );
        });
        if editor(
            ui,
            "input",
            self.input_generation,
            &mut self.input,
            MAX_TEXT,
        ) {
            self.output = None;
            self.error = None;
        }
        if self.input.len() > MAX_TEXT {
            ui.colored_label(
                theme::red(),
                "Input too large. Clear and paste up to 256 KiB.",
            );
        }
        if let Some(text) = &self.output {
            ui.horizontal(|ui| {
                ui.strong(format!("Output · {} bytes", text.len()));
                if ui.button("Copy output").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
            });
            egui::ScrollArea::vertical()
                .id_salt("extensions.output")
                .max_height(300.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut text.as_str())
                            .font(egui::FontSelection::FontId(egui::FontId::monospace(13.0)))
                            .desired_width(f32::INFINITY),
                    );
                });
        }
    }
}

fn editor(
    ui: &mut egui::Ui,
    id: &'static str,
    generation: u64,
    text: &mut String,
    limit: usize,
) -> bool {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(250.0)
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(text)
                    .id(egui::Id::unique(("perseid.extensions", id, generation)))
                    .font(egui::FontSelection::FontId(egui::FontId::monospace(13.0)))
                    .char_limit(limit + 1)
                    .desired_rows(10)
                    .desired_width(f32::INFINITY),
            )
            .changed()
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documentation_click_requests_the_matching_github_section() {
        for (page, anchor) in [
            (Page::Marketplace, "extensions"),
            (Page::Installed, "extensions"),
            (Page::Run, "extensions"),
            (Page::Custom, "build-a-custom-extension"),
        ] {
            let ctx = egui::Context::default();
            let mut pos = egui::Pos2::ZERO;
            ctx.run_ui(egui::RawInput::default(), |ui| {
                pos = documentation_link(ui, page).rect.center();
            })
            .drop_without_applying_deltas();
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let input = egui::RawInput {
                events: vec![egui::Event::PointerMoved(pos), click(true), click(false)],
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| {
                documentation_link(ui, page);
            });
            let expected = format!("{}/workbench.md#{anchor}", branding::DOCS_URL);
            assert!(
                output
                    .platform_output
                    .commands
                    .iter()
                    .any(|command| matches!(
                        command, egui::OutputCommand::OpenUrl(link) if link.url == expected
                    ))
            );
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn input_and_results_stay_out_of_storage_and_clear_on_project_change() {
        let mut state = Extensions::default();
        let index = state
            .library
            .add(Extension::parse(EXAMPLE).unwrap())
            .unwrap();
        state.receive(br#"{"header_counts":{"sensitive":2}}"#.to_vec());
        state.open(index);
        state.output = Some(state.library.0[index].tool.run(&state.input).unwrap());
        assert!(state.output.as_ref().unwrap().contains("sensitive"));
        let saved = state.library.snapshot().unwrap();
        assert!(!saved.contains("sensitive"));
        state.reset_workspace();
        assert!(state.input.is_empty());
        assert!(state.output.is_none());
        assert_eq!(state.library.snapshot().unwrap(), saved);
    }

    #[test]
    fn history_transfer_rejects_binary_and_oversized_messages() {
        let mut state = Extensions::default();
        state.receive(b"hello".to_vec());
        assert_eq!(state.input, "hello");
        assert!(state.page == Page::Run);
        state.receive(vec![255]);
        assert!(state.input.is_empty());
        assert!(state.error.as_deref().unwrap().contains("UTF-8"));
        state.receive(vec![0; MAX_TEXT + 1]);
        assert!(state.error.as_deref().unwrap().contains("256 KiB"));
    }

    #[test]
    fn pages_render_with_installed_tools() {
        let ctx = egui::Context::default();
        let mut state = Extensions::default();
        state.library.0[0].enabled = Some(true);
        state
            .library
            .add(Extension::parse(EXAMPLE).unwrap())
            .unwrap();
        for page in [Page::Marketplace, Page::Installed, Page::Custom, Page::Run] {
            state.page = page;
            let output = ctx.run_ui(egui::RawInput::default(), |ui| state.view(ui));
            assert!(!output.shapes.is_empty());
            output.drop_without_applying_deltas();
        }
    }
}
