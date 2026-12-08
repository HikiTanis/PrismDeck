use crate::project_paths::Directory;
use serde_json::Value;
use std::{collections::HashMap, fs, io, path::Path};

#[derive(Default)]
pub(crate) struct GeminiProjects {
    entries: Vec<(Directory, String, String)>,
    matches: HashMap<String, Option<usize>>,
}

impl GeminiProjects {
    pub fn read(home: &Path) -> Result<Self, String> {
        let mut registry = Self::default();
        let Some(parent) = home.parent() else {
            return Ok(registry);
        };
        let raw = match fs::read(parent.join("projects.json")) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(registry),
            Err(e) => return Err(format!("Gemini projects.json: {e}")),
        };
        let value: Value =
            serde_json::from_slice(&raw).map_err(|e| format!("Gemini projects.json: {e}"))?;
        if let Some(projects) = value["projects"].as_object() {
            for (project, value) in projects {
                if let Some(alias) = value.as_str() {
                    if Path::new(alias).file_name() == Some(alias.as_ref()) {
                        registry.entries.push((
                            Directory::resolve(&home.join(alias)),
                            alias.into(),
                            project.clone(),
                        ));
                    }
                }
            }
        }
        Ok(registry)
    }

    pub fn lookup(&mut self, home: &Path, alias: &str) -> Result<Option<(&str, &str)>, String> {
        let index = if let Some(found) = self.matches.get(alias) {
            *found
        } else {
            let dir = Directory::resolve(&home.join(alias));
            let mut found = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, (key, _, _))| key.same(&dir));
            let index = found.next().map(|(i, _)| i);
            if found.next().is_some() {
                return Err(format!(
                    "Gemini 项目别名 {alias} 对应多个项目，请检查 projects.json。"
                ));
            }
            self.matches.insert(alias.to_owned(), index);
            index
        };
        Ok(index.map(|i| {
            let (_, alias, project) = &self.entries[i];
            (alias.as_str(), project.as_str())
        }))
    }
}
