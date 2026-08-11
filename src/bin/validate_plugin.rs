//! Validate Cursor plugin manifest + skill frontmatter consistency.
//!
//! Exit 0 on success, 1 on failure.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use regex::Regex;
use serde_json::Value;

fn main() -> ExitCode {
    let repo_root = repo_root();
    let mut errors: Vec<String> = Vec::new();

    validate_manifest(&repo_root, &mut errors);
    validate_skills(&repo_root, &mut errors);

    if errors.is_empty() {
        println!("Validation passed.");
        ExitCode::SUCCESS
    } else {
        eprintln!("Validation failed:");
        for message in &errors {
            eprintln!("- {message}");
        }
        ExitCode::from(1)
    }
}

fn repo_root() -> PathBuf {
    if let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") {
        return PathBuf::from(manifest_dir);
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn validate_manifest(repo_root: &Path, errors: &mut Vec<String>) -> Value {
    let plugin_manifest = repo_root.join(".cursor-plugin").join("plugin.json");
    if !plugin_manifest.is_file() {
        errors.push(format!(
            "Missing plugin manifest: {}",
            rel(repo_root, &plugin_manifest)
        ));
        return Value::Null;
    }

    let text = match fs::read_to_string(&plugin_manifest) {
        Ok(t) => t,
        Err(e) => {
            errors.push(format!("Cannot read plugin.json: {e}"));
            return Value::Null;
        }
    };

    let data: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("Invalid JSON in plugin.json: {e}"));
            return Value::Null;
        }
    };

    let Some(obj) = data.as_object() else {
        errors.push("plugin.json must be a JSON object".into());
        return Value::Null;
    };

    let name_re = Regex::new(r"^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$").unwrap();
    let semver_re = Regex::new(r"^\d+\.\d+\.\d+$").unwrap();

    match obj.get("name").and_then(|v| v.as_str()) {
        Some(name) if name_re.is_match(name) => {}
        _ => errors.push(
            "plugin.json \"name\" must be lowercase kebab-case (e.g. aso-analyzer)".into(),
        ),
    }

    for field in ["displayName", "description", "license", "version"] {
        match obj.get(field).and_then(|v| v.as_str()) {
            Some(s) if !s.trim().is_empty() => {}
            _ => errors.push(format!("plugin.json missing or empty \"{field}\"")),
        }
    }

    if let Some(version) = obj.get("version").and_then(|v| v.as_str()) {
        if !semver_re.is_match(version) {
            errors.push(format!(
                "plugin.json \"version\" should be semver like 0.1.0 (got {version:?})"
            ));
        }
    }

    if obj.get("license").and_then(|v| v.as_str()) != Some("AGPL-3.0") {
        errors.push(
            "plugin.json \"license\" must be \"AGPL-3.0\" to match the repository".into(),
        );
    }

    let author_ok = obj
        .get("author")
        .and_then(|v| v.as_object())
        .and_then(|a| a.get("name"))
        .and_then(|v| v.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !author_ok {
        errors.push("plugin.json \"author.name\" is required".into());
    }

    let keywords_ok = obj
        .get("keywords")
        .and_then(|v| v.as_array())
        .map(|arr| !arr.is_empty() && arr.iter().all(|k| k.as_str().map(|s| !s.is_empty()).unwrap_or(false)))
        .unwrap_or(false);
    if !keywords_ok {
        errors.push("plugin.json \"keywords\" must be a non-empty array of strings".into());
    }

    if repo_root.join("mcp.json").exists() {
        errors.push(
            "mcp.json present but this plugin is skills-only; remove fake/unrunnable MCP config"
                .into(),
        );
    }

    if repo_root
        .join(".cursor-plugin")
        .join("marketplace.json")
        .exists()
    {
        errors.push(
            "marketplace.json found; this repo is a single-plugin root layout \
             (remove marketplace.json or switch to multi-plugin)"
                .into(),
        );
    }

    data
}

fn validate_skills(repo_root: &Path, errors: &mut Vec<String>) {
    let skills_dir = repo_root.join("skills");
    if !skills_dir.is_dir() {
        errors.push("Missing skills/ directory".into());
        return;
    }

    let mut skill_files: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(&skills_dir) {
        for entry in entries.flatten() {
            let skill_md = entry.path().join("SKILL.md");
            if skill_md.is_file() {
                skill_files.push(skill_md);
            }
        }
    }
    skill_files.sort();

    if skill_files.is_empty() {
        errors.push("No skills/*/SKILL.md files found".into());
        return;
    }

    let name_re = Regex::new(r"^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$").unwrap();

    for skill_md in skill_files {
        let folder_name = skill_md
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let text = match fs::read_to_string(&skill_md) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("{}: cannot read ({e})", rel(repo_root, &skill_md)));
                continue;
            }
        };
        let rel_path = rel(repo_root, &skill_md);
        let Some(fields) = parse_frontmatter(&text) else {
            errors.push(format!("{rel_path}: missing YAML frontmatter"));
            continue;
        };
        let name = fields.get("name").map(|s| s.trim()).unwrap_or("");
        let description = fields.get("description").map(|s| s.trim()).unwrap_or("");
        if name.is_empty() {
            errors.push(format!("{rel_path}: frontmatter missing \"name\""));
        } else if !name_re.is_match(name) {
            errors.push(format!("{rel_path}: \"name\" must be lowercase kebab-case"));
        } else if name != folder_name {
            errors.push(format!(
                "{rel_path}: frontmatter name \"{name}\" must match folder \"{folder_name}\""
            ));
        }
        if description.is_empty() {
            errors.push(format!("{rel_path}: frontmatter missing \"description\""));
        }
    }
}

fn parse_frontmatter(text: &str) -> Option<std::collections::HashMap<String, String>> {
    if !text.starts_with("---\n") {
        return None;
    }
    let rest = &text[4..];
    let end = rest.find("\n---\n")?;
    let block = &rest[..end];
    let mut fields = std::collections::HashMap::new();
    let mut current_key: Option<String> = None;
    let mut current_parts: Vec<String> = Vec::new();

    let flush =
        |key: &mut Option<String>, parts: &mut Vec<String>, fields: &mut std::collections::HashMap<String, String>| {
            if let Some(k) = key.take() {
                let mut value = parts
                    .drain(..)
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if value.starts_with('>') || value.starts_with('|') {
                    value = value[1..].trim().to_string();
                }
                fields.insert(k, value);
            }
        };

    let key_re = Regex::new(r"^[A-Za-z0-9_-]+:").unwrap();
    for line in block.split('\n') {
        if line.trim().is_empty() || line.trim().starts_with('#') {
            continue;
        }
        if key_re.is_match(line) && !line.starts_with(' ') {
            flush(&mut current_key, &mut current_parts, &mut fields);
            let (key, rest) = line.split_once(':').unwrap();
            current_key = Some(key.trim().to_string());
            let rest = rest.trim();
            if !rest.is_empty() {
                current_parts.push(rest.to_string());
            }
        } else if current_key.is_some() && (line.starts_with(' ') || line.starts_with('\t')) {
            current_parts.push(line.trim().to_string());
        } else if current_key.is_some() {
            current_parts.push(line.trim().to_string());
        }
    }
    flush(&mut current_key, &mut current_parts, &mut fields);
    Some(fields)
}

fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}
