//! Markdown-backed prompt commands and skills from global and project roots.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ledger_types::{
    PromptCapabilities, PromptCapability, PromptCapabilityInput, PromptCapabilityKind,
    PromptCapabilitySource,
};

use crate::error::ToolError;

const MAX_FILES: usize = 100;
const MAX_CONTENT_BYTES: usize = 64 * 1024;

/// Loads global definitions first, then lets project definitions replace
/// matching IDs. Only explicitly selected skills are later sent to the model.
pub fn load(
    global_root: &Path,
    project_dir: Option<&Path>,
) -> Result<PromptCapabilities, ToolError> {
    let mut commands = BTreeMap::new();
    let mut skills = BTreeMap::new();
    collect(
        &global_root.join("commands"),
        PromptCapabilitySource::Global,
        false,
        &mut commands,
    )?;
    collect(
        &global_root.join("skills"),
        PromptCapabilitySource::Global,
        true,
        &mut skills,
    )?;
    if let Some(project_dir) = project_dir {
        collect(
            &project_dir.join(".ledger").join("commands"),
            PromptCapabilitySource::Project,
            false,
            &mut commands,
        )?;
        collect(
            &project_dir.join(".ledger").join("skills"),
            PromptCapabilitySource::Project,
            true,
            &mut skills,
        )?;
    }
    Ok(PromptCapabilities {
        commands: commands.into_values().collect(),
        skills: skills.into_values().collect(),
    })
}

/// Loads only one source for its settings panel, without project overrides.
pub fn load_scope(
    root: &Path,
    source: PromptCapabilitySource,
) -> Result<PromptCapabilities, ToolError> {
    let mut commands = BTreeMap::new();
    let mut skills = BTreeMap::new();
    collect(&root.join("commands"), source, false, &mut commands)?;
    collect(&root.join("skills"), source, true, &mut skills)?;
    Ok(PromptCapabilities {
        commands: commands.into_values().collect(),
        skills: skills.into_values().collect(),
    })
}

/// Validates a new definition before its approval plan is shown.
pub(crate) fn validate_new(
    root: &Path,
    input: &PromptCapabilityInput,
) -> Result<PathBuf, ToolError> {
    validate(input)?;
    let path = capability_path(root, input.kind, &input.slug);
    if path.exists() {
        return Err(ToolError::InvalidRequest(format!(
            "prompt capability `{}` already exists",
            input.slug
        )));
    }
    Ok(path)
}

/// Creates or replaces one Markdown definition from a settings panel.
pub fn save(root: &Path, input: &PromptCapabilityInput) -> Result<(), ToolError> {
    validate(input)?;
    let path = capability_path(root, input.kind, &input.slug);
    if let Some(previous) = input.previous_slug.as_deref() {
        validate_slug(previous)?;
        let previous_path = capability_path(root, input.kind, previous);
        if !previous_path.exists() {
            return Err(ToolError::InvalidRequest(format!(
                "prompt capability `{previous}` no longer exists"
            )));
        }
        if previous != input.slug && path.exists() {
            return Err(ToolError::InvalidRequest(format!(
                "prompt capability `{}` already exists",
                input.slug
            )));
        }
    } else if path.exists() {
        return Err(ToolError::InvalidRequest(format!(
            "prompt capability `{}` already exists",
            input.slug
        )));
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}\n",
        input.name.trim(),
        input.description.trim(),
        input.content.trim()
    );
    fs::write(&path, text)?;
    if let Some(previous) = input.previous_slug.as_deref() {
        if previous != input.slug {
            delete(root, input.kind, previous)?;
        }
    }
    Ok(())
}

pub fn delete(root: &Path, kind: PromptCapabilityKind, slug: &str) -> Result<(), ToolError> {
    validate_slug(slug)?;
    let path = capability_path(root, kind, slug);
    if !path.exists() {
        return Err(ToolError::InvalidRequest(format!(
            "prompt capability `{slug}` no longer exists"
        )));
    }
    match kind {
        PromptCapabilityKind::Command => fs::remove_file(path)?,
        PromptCapabilityKind::Skill => {
            let directory = path.parent().unwrap_or(&path);
            fs::remove_dir_all(directory)?;
        }
    }
    Ok(())
}

/// Resolves selected IDs against a fresh load so deleted or renamed skills are
/// never silently ignored.
pub fn resolve_skills(
    catalog: &PromptCapabilities,
    ids: &[String],
) -> Result<Vec<PromptCapability>, ToolError> {
    ids.iter()
        .map(|id| {
            catalog
                .skills
                .iter()
                .find(|skill| &skill.id == id)
                .cloned()
                .ok_or_else(|| ToolError::InvalidRequest(format!("unknown or stale skill `{id}`")))
        })
        .collect()
}

fn capability_path(root: &Path, kind: PromptCapabilityKind, slug: &str) -> PathBuf {
    match kind {
        PromptCapabilityKind::Command => root.join("commands").join(format!("{slug}.md")),
        PromptCapabilityKind::Skill => root.join("skills").join(slug).join("SKILL.md"),
    }
}

fn validate(input: &PromptCapabilityInput) -> Result<(), ToolError> {
    validate_slug(&input.slug)?;
    if input.name.trim().is_empty()
        || input.name.contains(['\n', '\r'])
        || input.description.contains(['\n', '\r'])
    {
        return Err(ToolError::InvalidRequest(String::from(
            "capability name is required and metadata must be single-line",
        )));
    }
    if input.content.trim().is_empty() {
        return Err(ToolError::InvalidRequest(String::from(
            "capability content is required",
        )));
    }
    if input.content.len() > MAX_CONTENT_BYTES {
        return Err(ToolError::TooLarge(String::from(
            "prompt capability exceeds 64 KiB",
        )));
    }
    Ok(())
}

fn validate_slug(slug: &str) -> Result<(), ToolError> {
    let valid = !slug.is_empty()
        && slug.chars().count() <= 64
        && slug
            .chars()
            .all(|character| character.is_alphanumeric() || character == '-' || character == '_');
    if valid {
        Ok(())
    } else {
        Err(ToolError::InvalidRequest(String::from(
            "capability slug must contain only letters, numbers, '-' or '_'",
        )))
    }
}

fn collect(
    directory: &Path,
    source: PromptCapabilitySource,
    skill: bool,
    output: &mut BTreeMap<String, PromptCapability>,
) -> Result<(), ToolError> {
    for (slug, path) in definition_paths(directory, skill)? {
        let text = fs::read_to_string(&path)?;
        if text.len() > MAX_CONTENT_BYTES {
            return Err(ToolError::TooLarge(format!(
                "prompt capability {} exceeds 64 KiB",
                path.display()
            )));
        }
        let fallback = if skill {
            "自定义技能"
        } else {
            "自定义命令"
        };
        let definition = parse(&text, &slug, fallback);
        let id = format!("{}:{slug}", source_id(source));
        output.insert(
            slug.clone(),
            PromptCapability {
                id,
                name: definition.name,
                description: definition.description,
                source,
                content: definition.body,
            },
        );
    }
    Ok(())
}

fn definition_paths(directory: &Path, skill: bool) -> Result<Vec<(String, PathBuf)>, ToolError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        let markdown = if skill && file_type.is_dir() {
            path.join("SKILL.md")
        } else if !skill && file_type.is_file() && path.extension().is_some_and(|ext| ext == "md") {
            path.clone()
        } else {
            continue;
        };
        if !markdown.is_file() {
            continue;
        }
        let slug = if skill {
            entry.file_name().to_string_lossy().into_owned()
        } else {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        if !slug.is_empty() && !slug.starts_with('.') {
            paths.push((slug, markdown));
        }
    }
    paths.sort();
    paths.truncate(MAX_FILES);
    Ok(paths)
}

struct Definition {
    name: String,
    description: String,
    body: String,
}

fn parse(text: &str, fallback_name: &str, fallback_description: &str) -> Definition {
    let normalized = text.replace("\r\n", "\n");
    let mut name = fallback_name.to_string();
    let mut description = fallback_description.to_string();
    let mut body = normalized.as_str();
    if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some((frontmatter, remainder)) = rest.split_once("\n---\n") {
            for line in frontmatter.lines() {
                if let Some(value) = line.strip_prefix("name:") {
                    name = nonempty(value, fallback_name);
                } else if let Some(value) = line.strip_prefix("description:") {
                    description = nonempty(value, fallback_description);
                }
            }
            body = remainder;
        }
    }
    Definition {
        name,
        description,
        body: body.trim().to_string(),
    }
}

fn nonempty(value: &str, fallback: &str) -> String {
    let value = value.trim().trim_matches(['"', '\'']);
    if value.is_empty() {
        fallback.to_string()
    } else {
        value.to_string()
    }
}

fn source_id(source: PromptCapabilitySource) -> &'static str {
    match source {
        PromptCapabilitySource::Global => "global",
        PromptCapabilitySource::Project => "project",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_definitions_override_global_ones() {
        let global = tempfile::tempdir().unwrap();
        let project_dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(global.path().join("commands")).unwrap();
        fs::create_dir_all(project_dir.path().join(".ledger/commands")).unwrap();
        fs::write(global.path().join("commands/shared.md"), "global").unwrap();
        fs::write(global.path().join("commands/global.md"), "global only").unwrap();
        fs::write(
            project_dir.path().join(".ledger/commands/shared.md"),
            "---\nname: 项目命令\ndescription: 项目说明\n---\nproject",
        )
        .unwrap();

        let catalog = load(global.path(), Some(project_dir.path())).unwrap();
        assert_eq!(catalog.commands.len(), 2);
        let shared = catalog
            .commands
            .iter()
            .find(|command| command.id == "project:shared")
            .unwrap();
        assert_eq!(shared.name, "项目命令");
        assert_eq!(shared.description, "项目说明");
        assert_eq!(shared.content, "project");
        assert!(!catalog
            .commands
            .iter()
            .any(|command| command.id == "global:shared"));
    }

    #[test]
    fn loads_skills_and_rejects_stale_ids() {
        let global = tempfile::tempdir().unwrap();
        let project_dir = tempfile::tempdir().unwrap();
        let skill = global.path().join("skills/quality");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "Use the project quality rules.").unwrap();

        let catalog = load(global.path(), Some(project_dir.path())).unwrap();
        let selected = resolve_skills(&catalog, &[String::from("global:quality")]).unwrap();
        assert_eq!(selected[0].name, "quality");
        assert!(resolve_skills(&catalog, &[String::from("project:missing")]).is_err());
    }

    #[test]
    fn saves_renames_and_deletes_definitions() {
        let root = tempfile::tempdir().unwrap();
        let input = PromptCapabilityInput {
            kind: PromptCapabilityKind::Command,
            source: PromptCapabilitySource::Global,
            slug: String::from("quality"),
            name: String::from("质量检查"),
            description: String::from("检查数据质量"),
            content: String::from("检查空值与重复值。"),
            previous_slug: None,
        };
        save(root.path(), &input).unwrap();
        let catalog = load_scope(root.path(), PromptCapabilitySource::Global).unwrap();
        assert_eq!(catalog.commands[0].name, "质量检查");

        let renamed = PromptCapabilityInput {
            slug: String::from("data-quality"),
            previous_slug: Some(String::from("quality")),
            ..input
        };
        save(root.path(), &renamed).unwrap();
        assert!(!root.path().join("commands/quality.md").exists());
        assert!(root.path().join("commands/data-quality.md").is_file());

        delete(root.path(), PromptCapabilityKind::Command, "data-quality").unwrap();
        let catalog = load_scope(root.path(), PromptCapabilitySource::Global).unwrap();
        assert!(catalog.commands.is_empty());

        let skill = PromptCapabilityInput {
            kind: PromptCapabilityKind::Skill,
            slug: String::from("quality"),
            previous_slug: None,
            ..renamed
        };
        save(root.path(), &skill).unwrap();
        assert!(root.path().join("skills/quality/SKILL.md").is_file());
        let renamed_skill = PromptCapabilityInput {
            slug: String::from("data-quality"),
            previous_slug: Some(String::from("quality")),
            ..skill
        };
        save(root.path(), &renamed_skill).unwrap();
        assert!(!root.path().join("skills/quality").exists());
        delete(root.path(), PromptCapabilityKind::Skill, "data-quality").unwrap();
        assert!(!root.path().join("skills/data-quality").exists());
    }
}
