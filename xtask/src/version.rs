//! Version single-source bumping for the Rust workspace and publish metadata.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BumpKind {
    Patch,
    Minor,
    Major,
}

impl BumpKind {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "patch" => Ok(Self::Patch),
            "minor" => Ok(Self::Minor),
            "major" => Ok(Self::Major),
            _ => Err(format!(
                "非法 --bump 值 {value:?}，必须为 major、minor 或 patch"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Patch => "patch",
            Self::Minor => "minor",
            Self::Major => "major",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BumpOutcome {
    pub old_version: String,
    pub new_version: String,
    pub old_build: u64,
    pub new_build: u64,
    pub dry_run: bool,
    pub changed_files: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
struct PlannedFile {
    path: PathBuf,
    relative: String,
    bytes: Vec<u8>,
}

pub fn bump_semver(version: &str, kind: BumpKind) -> Result<String, String> {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3 {
        return Err(format!("非法语义化版本：{version}"));
    }
    let mut numbers = [0u64; 3];
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!("非法语义化版本：{version}"));
        }
        numbers[index] = part
            .parse::<u64>()
            .map_err(|_| format!("非法语义化版本：{version}"))?;
    }
    let [major, minor, patch] = numbers;
    Ok(match kind {
        BumpKind::Major => format!("{}.0.0", major + 1),
        BumpKind::Minor => format!("{major}.{}.0", minor + 1),
        BumpKind::Patch => format!("{major}.{minor}.{}", patch + 1),
    })
}

fn read_current_version(root: &Path) -> Result<(String, u64), String> {
    let path = root.join("version.json");
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("无法读取 {}: {error}", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("无法解析 {}: {error}", path.display()))?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "version.json 缺少字符串 version".to_string())?
        .to_string();
    let build = value
        .get("build")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "version.json 缺少无符号整数 build".to_string())?;
    Ok((version, build))
}

fn replace_between(
    text: &str,
    prefix: &str,
    suffix: &str,
    replacement: &str,
    label: &str,
) -> Result<String, String> {
    let start = text
        .find(prefix)
        .ok_or_else(|| format!("{label}: 未找到前缀 {prefix:?}"))?
        + prefix.len();
    let end = text[start..]
        .find(suffix)
        .map(|offset| start + offset)
        .ok_or_else(|| format!("{label}: 未找到后缀 {suffix:?}"))?;
    let mut output = String::with_capacity(text.len() - (end - start) + replacement.len());
    output.push_str(&text[..start]);
    output.push_str(replacement);
    output.push_str(&text[end..]);
    Ok(output)
}

fn replace_digits_after(
    text: &str,
    prefix: &str,
    replacement: &str,
    label: &str,
) -> Result<String, String> {
    let start = text
        .find(prefix)
        .ok_or_else(|| format!("{label}: 未找到 {prefix:?}"))?
        + prefix.len();
    let end = text[start..].bytes().take_while(u8::is_ascii_digit).count() + start;
    if end == start {
        return Err(format!("{label}: {prefix:?} 后没有数字"));
    }
    let mut output = String::with_capacity(text.len() - (end - start) + replacement.len());
    output.push_str(&text[..start]);
    output.push_str(replacement);
    output.push_str(&text[end..]);
    Ok(output)
}

fn update_root_cargo_toml(text: &str, new_version: &str) -> Result<String, String> {
    let mut output = String::with_capacity(text.len());
    let mut in_workspace_package = false;
    let mut replaced = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_workspace_package = trimmed == "[workspace.package]";
            output.push_str(line);
            continue;
        }
        if in_workspace_package && !replaced {
            if let Some((key, _value)) = trimmed.split_once('=') {
                if key.trim() == "version" {
                    let eq = line
                        .find('=')
                        .ok_or_else(|| "Cargo.toml 的 version 行无效".to_string())?;
                    let after_eq = &line[eq + 1..];
                    let quote = after_eq
                        .find('"')
                        .ok_or_else(|| "Cargo.toml 的 version 不是字符串".to_string())?;
                    let value_start = eq + 1 + quote + 1;
                    let value_end = line[value_start..]
                        .find('"')
                        .map(|offset| value_start + offset)
                        .ok_or_else(|| "Cargo.toml 的 version 字符串未闭合".to_string())?;
                    output.push_str(&line[..value_start]);
                    output.push_str(new_version);
                    output.push_str(&line[value_end..]);
                    replaced = true;
                    continue;
                }
            }
        }
        output.push_str(line);
    }
    if !replaced {
        return Err("Cargo.toml 缺少 [workspace.package] 的 version".to_string());
    }
    Ok(output)
}

fn validate_src_tauri_manifest(root: &Path) -> Result<(), String> {
    let path = root.join("src-tauri").join("Cargo.toml");
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("无法读取 {}: {error}", path.display()))?;
    let mut in_package = false;
    let mut found = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package
            && (trimmed == "version.workspace = true"
                || trimmed == "version = { workspace = true }")
        {
            found = true;
            break;
        }
    }
    if found {
        Ok(())
    } else {
        Err("src-tauri/Cargo.toml 必须使用 version.workspace = true".to_string())
    }
}

fn workspace_package_names(root: &Path) -> Result<BTreeSet<String>, String> {
    let manifest_path = root.join("Cargo.toml");
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("无法读取 {}: {error}", manifest_path.display()))?;
    let manifest: toml::Value = toml::from_str(&manifest_text)
        .map_err(|error| format!("无法解析 {}: {error}", manifest_path.display()))?;
    let members = manifest
        .get("workspace")
        .and_then(|value| value.get("members"))
        .and_then(toml::Value::as_array)
        .ok_or_else(|| "Cargo.toml 缺少 workspace.members".to_string())?;

    let mut package_dirs = Vec::new();
    for member in members {
        let member = member
            .as_str()
            .ok_or_else(|| "workspace.members 必须仅含字符串".to_string())?;
        if let Some(prefix) = member.strip_suffix("/*") {
            let directory = root.join(prefix);
            let mut children: Vec<_> = fs::read_dir(&directory)
                .map_err(|error| format!("无法读取 {}: {error}", directory.display()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("无法遍历 {}: {error}", directory.display()))?
                .into_iter()
                .map(|entry| entry.path())
                .filter(|path| path.join("Cargo.toml").is_file())
                .collect();
            children.sort();
            package_dirs.extend(children);
        } else {
            package_dirs.push(root.join(member));
        }
    }
    package_dirs.sort();
    package_dirs.dedup();

    let mut names = BTreeSet::new();
    for directory in package_dirs {
        let path = directory.join("Cargo.toml");
        if !path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("无法读取 {}: {error}", path.display()))?;
        let value: toml::Value = toml::from_str(&text)
            .map_err(|error| format!("无法解析 {}: {error}", path.display()))?;
        if let Some(name) = value
            .get("package")
            .and_then(|package| package.get("name"))
            .and_then(toml::Value::as_str)
        {
            names.insert(name.to_string());
        }
    }
    if names.is_empty() {
        return Err("workspace 中没有可识别的 package.name".to_string());
    }
    Ok(names)
}

fn update_cargo_lock(
    text: &str,
    old_version: &str,
    new_version: &str,
    local_packages: &BTreeSet<String>,
) -> Result<String, String> {
    let mut output = String::with_capacity(text.len());
    let mut in_package = false;
    let mut block_local_name: Option<String> = None;
    let mut block_version_seen = false;
    let mut touched = BTreeSet::new();

    let finalize = |name: &Option<String>,
                    version_seen: &mut bool,
                    touched: &mut BTreeSet<String>|
     -> Result<(), String> {
        if let Some(name) = name {
            if !*version_seen {
                return Err(format!("Cargo.lock 中本地包 {name} 缺少 version"));
            }
            touched.insert(name.clone());
        }
        *version_seen = false;
        Ok(())
    };

    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == "[[package]]" {
            finalize(&block_local_name, &mut block_version_seen, &mut touched)?;
            in_package = true;
            block_local_name = None;
            output.push_str(line);
            continue;
        }
        if in_package {
            if let Some(rest) = trimmed.strip_prefix("name = \"") {
                if let Some(end) = rest.find('"') {
                    let name = &rest[..end];
                    if local_packages.contains(name) {
                        block_local_name = Some(name.to_string());
                    }
                }
            } else if let Some(name) = &block_local_name {
                if let Some(rest) = trimmed.strip_prefix("version = \"") {
                    if let Some(end) = rest.find('"') {
                        let version = &rest[..end];
                        if version == old_version {
                            let quote = line
                                .find('"')
                                .ok_or_else(|| "Cargo.lock version 行无引号".to_string())?;
                            let value_start = quote + 1;
                            let value_end = line[value_start..]
                                .find('"')
                                .map(|offset| value_start + offset)
                                .ok_or_else(|| "Cargo.lock version 字符串未闭合".to_string())?;
                            output.push_str(&line[..value_start]);
                            output.push_str(new_version);
                            output.push_str(&line[value_end..]);
                            block_version_seen = true;
                            continue;
                        } else {
                            return Err(format!(
                                "Cargo.lock 中本地包 {name} 的 version 为 {version}，与 version.json 的 {old_version} 不一致"
                            ));
                        }
                    }
                }
            }
        }
        output.push_str(line);
    }
    finalize(&block_local_name, &mut block_version_seen, &mut touched)?;
    let missing: Vec<String> = local_packages.difference(&touched).cloned().collect();
    if !missing.is_empty() {
        return Err(format!(
            "Cargo.lock 缺少本地 workspace 包：{}",
            missing.join(", ")
        ));
    }
    Ok(output)
}

fn update_tauri_conf(text: &str, new_version: &str) -> Result<String, String> {
    let key = "\"version\"";
    let key_pos = text
        .find(key)
        .ok_or_else(|| "tauri.conf.json 缺少 version 字段".to_string())?;
    let after_key = key_pos + key.len();
    let colon = text[after_key..]
        .find(':')
        .map(|offset| after_key + offset)
        .ok_or_else(|| "tauri.conf.json version 字段格式无效".to_string())?;
    let value_start = text[colon + 1..]
        .find('"')
        .map(|offset| colon + 1 + offset + 1)
        .ok_or_else(|| "tauri.conf.json version 不是字符串".to_string())?;
    let value_end = text[value_start..]
        .find('"')
        .map(|offset| value_start + offset)
        .ok_or_else(|| "tauri.conf.json version 字符串未闭合".to_string())?;
    let mut output = String::with_capacity(text.len());
    output.push_str(&text[..value_start]);
    output.push_str(new_version);
    output.push_str(&text[value_end..]);
    let parsed: serde_json::Value = serde_json::from_str(&output)
        .map_err(|error| format!("更新后的 tauri.conf.json 无法解析: {error}"))?;
    if parsed.get("version").and_then(serde_json::Value::as_str) != Some(new_version) {
        return Err("tauri.conf.json version 更新失败".to_string());
    }
    Ok(output)
}

fn update_readme(text: &str, new_version: &str, new_build: u64) -> Result<String, String> {
    let build = new_build.to_string();
    let mut output = replace_between(
        text,
        "badge/version-v",
        "-blue",
        new_version,
        "README 版本 badge",
    )?;
    output = replace_between(
        &output,
        "badge/build-",
        "-lightgrey",
        &build,
        "README 构建号 badge",
    )?;
    output = replace_between(&output, "如 `v", "`", new_version, "README 版本示例")?;
    Ok(output)
}

fn update_svg(text: &str, new_version: &str, new_build: u64) -> Result<String, String> {
    let version_prefix = ">v";
    let version_start = text
        .find(version_prefix)
        .ok_or_else(|| "SVG 缺少版本前缀 >v".to_string())?
        + version_prefix.len();
    let build_marker = " (build ";
    let version_end = text[version_start..]
        .find(build_marker)
        .map(|offset| version_start + offset)
        .ok_or_else(|| "SVG 缺少 (build N)".to_string())?;
    let build_start = version_end + build_marker.len();
    let build_end = text[build_start..]
        .find(')')
        .map(|offset| build_start + offset)
        .ok_or_else(|| "SVG build 数字缺少右括号".to_string())?;
    if !text[build_start..build_end]
        .bytes()
        .all(|byte| byte.is_ascii_digit())
    {
        return Err("SVG build 字段不是数字".to_string());
    }
    let build = new_build.to_string();
    let mut output = String::with_capacity(text.len() + new_version.len());
    output.push_str(&text[..version_start]);
    output.push_str(new_version);
    output.push_str(&text[version_end..build_start]);
    output.push_str(&build);
    output.push_str(&text[build_end..]);
    Ok(output)
}

fn update_dashboard(text: &str, new_version: &str, new_build: u64) -> Result<String, String> {
    let marker = "app: { name: \"Skill MCP Studio\", version: \"";
    let position = text
        .find(marker)
        .ok_or_else(|| "dashboard.html 缺少浏览器版本兜底".to_string())?;
    let line_start = text[..position].rfind('\n').map_or(0, |index| index + 1);
    let line_end = text[position..]
        .find('\n')
        .map_or(text.len(), |offset| position + offset);
    let mut line = text[line_start..line_end].to_string();
    let build = new_build.to_string();
    line = replace_between(
        &line,
        marker,
        "\", build: ",
        new_version,
        "dashboard 版本兜底",
    )?;
    line = replace_digits_after(&line, "build: ", &build, "dashboard build")?;
    line = replace_digits_after(&line, "build_number: ", &build, "dashboard build_number")?;
    let full = format!("v{new_version} (build {new_build})");
    line = replace_between(&line, "full: \"", "\"", &full, "dashboard full 版本字符串")?;
    let mut output = String::with_capacity(text.len() - (line_end - line_start) + line.len());
    output.push_str(&text[..line_start]);
    output.push_str(&line);
    output.push_str(&text[line_end..]);
    Ok(output)
}

fn update_issue_template(text: &str, new_version: &str, new_build: u64) -> Result<String, String> {
    let prefix = "如 `v";
    let version_start = text
        .find(prefix)
        .ok_or_else(|| "Issue 模板缺少版本示例".to_string())?
        + prefix.len();
    let separator = " build ";
    let version_end = text[version_start..]
        .find(separator)
        .map(|offset| version_start + offset)
        .ok_or_else(|| "Issue 模板版本示例缺少 build".to_string())?;
    let build_start = version_end + separator.len();
    let build_end = text[build_start..]
        .find('`')
        .map(|offset| build_start + offset)
        .ok_or_else(|| "Issue 模板版本示例未闭合".to_string())?;
    if !text[build_start..build_end]
        .bytes()
        .all(|byte| byte.is_ascii_digit())
    {
        return Err("Issue 模板 build 不是数字".to_string());
    }
    let build = new_build.to_string();
    let mut output = String::with_capacity(text.len() + new_version.len());
    output.push_str(&text[..version_start]);
    output.push_str(new_version);
    output.push_str(&text[version_end..build_start]);
    output.push_str(&build);
    output.push_str(&text[build_end..]);
    Ok(output)
}

fn demote_old_markers(text: &str) -> String {
    text.replace("当前发布版本（build ", "历史发布版本（build ")
}

fn update_changelog(
    text: &str,
    new_version: &str,
    new_build: u64,
) -> Result<(String, Vec<String>), String> {
    let unreleased_marker = "[Unreleased]: ";
    let line_start = text
        .find(unreleased_marker)
        .ok_or_else(|| "CHANGELOG 缺少 [Unreleased] 链接".to_string())?;
    let line_end_with_newline = text[line_start..]
        .find('\n')
        .map(|offset| line_start + offset + 1);
    let line_end = line_end_with_newline.unwrap_or(text.len());
    let old_line = &text[line_start..line_end];
    let compare_marker = "/compare/v";
    let url_start = unreleased_marker.len();
    let compare_relative = old_line[url_start..]
        .find(compare_marker)
        .ok_or_else(|| "CHANGELOG [Unreleased] 链接缺少 /compare/v".to_string())?;
    let compare_start = url_start + compare_relative + compare_marker.len();
    let compare_end = old_line[compare_start..]
        .find("...HEAD")
        .map(|offset| compare_start + offset)
        .ok_or_else(|| "CHANGELOG [Unreleased] 链接缺少 ...HEAD".to_string())?;
    let compare_base = &old_line[url_start..url_start + compare_relative];
    let mut updated_line = String::new();
    updated_line.push_str(&old_line[..compare_start]);
    updated_line.push_str(new_version);
    updated_line.push_str(&old_line[compare_end..]);

    let mut output = String::with_capacity(text.len() + 128);
    output.push_str(&text[..line_start]);
    output.push_str(&updated_line);
    if !updated_line.ends_with('\n') {
        output.push('\n');
    }
    let version_link = format!("[v{new_version}]: ");
    if !text.contains(&version_link) {
        output.push_str(&format!(
            "[v{new_version}]: {compare_base}/releases/tag/v{new_version}\n"
        ));
    }
    output.push_str(&text[line_end..]);

    let mut warnings = Vec::new();
    let heading_prefix = format!("## [v{new_version}]");
    let heading_start = output
        .split_inclusive('\n')
        .scan(0usize, |offset, line| {
            let start = *offset;
            *offset += line.len();
            Some((start, line))
        })
        .find_map(|(start, line)| {
            if line
                .trim_end_matches(['\r', '\n'])
                .starts_with(&heading_prefix)
            {
                Some(start)
            } else {
                None
            }
        });

    let Some(heading_start) = heading_start else {
        warnings.push(format!(
            "CHANGELOG 缺少 {heading_prefix} 正文段落，跳过 build 标注同步"
        ));
        return Ok((output, warnings));
    };

    let heading_end = output[heading_start..]
        .find('\n')
        .map_or(output.len(), |offset| heading_start + offset + 1);
    let section_end = output[heading_end..]
        .find("\n## [")
        .map_or(output.len(), |offset| heading_end + offset + 1);

    let before = demote_old_markers(&output[..heading_start]);
    let heading = &output[heading_start..heading_end];
    let raw_section = &output[heading_end..section_end];
    let after = demote_old_markers(&output[section_end..]);

    let marker = "当前发布版本（build ";
    let new_section = if let Some(marker_pos) = raw_section.find(marker) {
        let digits_start = marker_pos + marker.len();
        let digits_end = raw_section[digits_start..]
            .find('）')
            .map(|offset| digits_start + offset)
            .ok_or_else(|| "CHANGELOG build 标注缺少右括号".to_string())?;
        if !raw_section[digits_start..digits_end]
            .bytes()
            .all(|byte| byte.is_ascii_digit())
        {
            return Err("CHANGELOG build 标注不是数字".to_string());
        }
        let mut section = String::with_capacity(raw_section.len());
        section.push_str(&raw_section[..digits_start]);
        section.push_str(&new_build.to_string());
        section.push_str(&raw_section[digits_end..]);
        section
    } else {
        let body = raw_section.trim_start_matches('\n');
        format!("\n当前发布版本（build {new_build}）。\n\n{body}")
    };

    let mut final_output =
        String::with_capacity(before.len() + heading.len() + new_section.len() + after.len());
    final_output.push_str(&before);
    final_output.push_str(heading);
    final_output.push_str(&new_section);
    final_output.push_str(&after);
    Ok((final_output, warnings))
}

fn read_required(root: &Path, relative: &str) -> Result<String, String> {
    let path = root.join(relative);
    fs::read_to_string(&path).map_err(|error| format!("无法读取 {}: {error}", path.display()))
}

fn planned(
    root: &Path,
    relative: &str,
    original: &str,
    updated: String,
    files: &mut Vec<PlannedFile>,
) {
    if original != updated {
        files.push(PlannedFile {
            path: root.join(relative),
            relative: relative.to_string(),
            bytes: updated.into_bytes(),
        });
    }
}

pub fn bump(root: &Path, kind: BumpKind, dry_run: bool) -> Result<BumpOutcome, String> {
    let (old_version, old_build) = read_current_version(root)?;
    let new_version = bump_semver(&old_version, kind)?;
    let new_build = old_build + 1;
    validate_src_tauri_manifest(root)?;
    let local_packages = workspace_package_names(root)?;

    let mut files = Vec::new();

    let version_json =
        format!("{{\n  \"version\": \"{new_version}\",\n  \"build\": {new_build}\n}}\n");
    let original_version = read_required(root, "version.json")?;
    planned(
        root,
        "version.json",
        &original_version,
        version_json,
        &mut files,
    );

    let cargo_toml = read_required(root, "Cargo.toml")?;
    let updated_cargo_toml = update_root_cargo_toml(&cargo_toml, &new_version)?;
    planned(
        root,
        "Cargo.toml",
        &cargo_toml,
        updated_cargo_toml,
        &mut files,
    );

    let cargo_lock = read_required(root, "Cargo.lock")?;
    let updated_cargo_lock =
        update_cargo_lock(&cargo_lock, &old_version, &new_version, &local_packages)?;
    planned(
        root,
        "Cargo.lock",
        &cargo_lock,
        updated_cargo_lock,
        &mut files,
    );

    let tauri_conf = read_required(root, "src-tauri/tauri.conf.json")?;
    let updated_tauri_conf = update_tauri_conf(&tauri_conf, &new_version)?;
    planned(
        root,
        "src-tauri/tauri.conf.json",
        &tauri_conf,
        updated_tauri_conf,
        &mut files,
    );

    let readme = read_required(root, "README.md")?;
    let updated_readme = update_readme(&readme, &new_version, new_build)?;
    planned(root, "README.md", &readme, updated_readme, &mut files);

    let security = read_required(root, "SECURITY.md")?;
    let updated_security = replace_between(
        &security,
        "仅支持最新发布版本（当前 `v",
        "`",
        &new_version,
        "SECURITY 当前版本",
    )?;
    planned(root, "SECURITY.md", &security, updated_security, &mut files);

    let svg = read_required(root, "skill-mcp-studio-architecture.svg")?;
    let updated_svg = update_svg(&svg, &new_version, new_build)?;
    planned(
        root,
        "skill-mcp-studio-architecture.svg",
        &svg,
        updated_svg,
        &mut files,
    );

    let dashboard = read_required(root, "gui/dashboard.html")?;
    let updated_dashboard = update_dashboard(&dashboard, &new_version, new_build)?;
    planned(
        root,
        "gui/dashboard.html",
        &dashboard,
        updated_dashboard,
        &mut files,
    );

    let issue = read_required(root, ".github/ISSUE_TEMPLATE/bug_report.md")?;
    let updated_issue = update_issue_template(&issue, &new_version, new_build)?;
    planned(
        root,
        ".github/ISSUE_TEMPLATE/bug_report.md",
        &issue,
        updated_issue,
        &mut files,
    );

    let changelog = read_required(root, "CHANGELOG.md")?;
    let (updated_changelog, warnings) = update_changelog(&changelog, &new_version, new_build)?;
    planned(
        root,
        "CHANGELOG.md",
        &changelog,
        updated_changelog,
        &mut files,
    );

    let changed_files: Vec<String> = files.iter().map(|file| file.relative.clone()).collect();
    if !dry_run {
        for file in &files {
            fs::write(&file.path, &file.bytes)
                .map_err(|error| format!("无法写入 {}: {error}", file.path.display()))?;
        }
    }
    Ok(BumpOutcome {
        old_version,
        new_version,
        old_build,
        new_build,
        dry_run,
        changed_files,
        warnings,
    })
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let mut kind = None;
    let mut dry_run = false;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--bump" => {
                if kind.is_some() {
                    return Err("--bump 只能出现一次".to_string());
                }
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--bump 需要 major、minor 或 patch".to_string())?;
                kind = Some(BumpKind::parse(value)?);
                index += 2;
            }
            arg if arg.starts_with("--bump=") => {
                if kind.is_some() {
                    return Err("--bump 只能出现一次".to_string());
                }
                kind = Some(BumpKind::parse(&arg["--bump=".len()..])?);
                index += 1;
            }
            "--dry-run" => {
                dry_run = true;
                index += 1;
            }
            other => return Err(format!("bump-version 未知参数：{other}")),
        }
    }
    let kind = kind.ok_or_else(|| {
        "用法: cargo xtask bump-version --bump <major|minor|patch> [--dry-run]".to_string()
    })?;
    let outcome = bump(root, kind, dry_run)?;
    println!(
        "版本 {} -> {}（build {} -> {}）{}",
        outcome.old_version,
        outcome.new_version,
        outcome.old_build,
        outcome.new_build,
        if dry_run { " [dry-run]" } else { "" }
    );
    for warning in &outcome.warnings {
        eprintln!("[提醒] {warning}");
    }
    Ok(())
}
