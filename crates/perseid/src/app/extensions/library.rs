use super::engine::{self, Extension};
use serde::{Deserialize, Serialize};

pub(super) struct Entry {
    pub tool: Extension,
    pub enabled: Option<bool>,
    pub custom: bool,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    enabled: bool,
    source: Source,
}

#[derive(Serialize, Deserialize)]
enum Source {
    Builtin(String),
    Custom(Extension),
}

pub(super) struct Library(pub Vec<Entry>);

impl Default for Library {
    fn default() -> Self {
        Self(
            engine::catalog()
                .into_iter()
                .map(|tool| Entry {
                    tool,
                    enabled: None,
                    custom: false,
                })
                .collect(),
        )
    }
}

impl Library {
    pub fn add(&mut self, tool: Extension) -> Result<usize, String> {
        tool.validate()?;
        if self
            .0
            .iter()
            .any(|e| e.tool.name.eq_ignore_ascii_case(&tool.name))
        {
            return Err(
                "Name already in use. Rename the extension or remove the installed copy.".into(),
            );
        }
        let index = self.0.len();
        self.0.push(Entry {
            tool,
            enabled: Some(true),
            custom: true,
        });
        Ok(index)
    }

    pub fn remove(&mut self, index: usize) {
        if self.0[index].custom {
            self.0.remove(index);
        } else {
            self.0[index].enabled = None;
        }
    }

    pub fn restore(text: &str) -> Result<Self, String> {
        let mut library = Self::default();
        let saved: Vec<Saved> = serde_json::from_str(text).map_err(|e| e.to_string())?;
        for item in saved {
            let index = match item.source {
                Source::Builtin(name) => {
                    let Some(index) = library
                        .0
                        .iter()
                        .position(|e| !e.custom && e.tool.name == name)
                    else {
                        continue;
                    };
                    index
                }
                Source::Custom(tool) => library.add(tool)?,
            };
            library.0[index].enabled = Some(item.enabled);
        }
        Ok(library)
    }

    pub fn snapshot(&self) -> Option<String> {
        let saved: Vec<_> = self
            .0
            .iter()
            .filter_map(|entry| {
                Some(Saved {
                    enabled: entry.enabled?,
                    source: if entry.custom {
                        Source::Custom(entry.tool.clone())
                    } else {
                        Source::Builtin(entry.tool.name.clone())
                    },
                })
            })
            .collect();
        (!saved.is_empty())
            .then(|| serde_json::to_string(&saved).expect("serializable extension definitions"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_disable_restore_remove() {
        let mut lib = Library::default();
        assert!(lib.snapshot().is_none());
        lib.0[0].enabled = Some(false);
        assert!(lib.add(lib.0[0].tool.clone()).is_err());
        let tool = Extension::parse(r#"{"name":"Clean","steps":["trim"]}"#).unwrap();
        let i = lib.add(tool).unwrap();
        assert!(lib.add(lib.0[i].tool.clone()).is_err());
        let saved = lib.snapshot().unwrap();
        let mut lib = Library::restore(&saved).unwrap();
        assert_eq!(lib.0[0].enabled, Some(false));
        assert_eq!(lib.0[i].enabled, Some(true));
        assert_eq!(lib.0[i].tool.run(" text ").unwrap(), "text");
        lib.remove(i);
        lib.remove(0);
        assert!(lib.snapshot().is_none());
        assert!(Library::restore("invalid").is_err());
    }
}
