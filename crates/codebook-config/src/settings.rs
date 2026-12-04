use crate::helpers::expand_tilde;
use glob::Pattern;
use log::warn;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{self, Path, PathBuf};
use std::sync::Arc;

/// A single `[[custom_dictionaries_definitions]]` block: a word list in a
/// local file, used like any other dictionary once its `name` is listed in
/// `dictionaries` (or an override's `dictionaries`/`extra_dictionaries`).
#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq)]
pub struct CustomDictionariesEntry {
    /// The name of the custom dictionary, normalized to lowercase like other
    /// dictionary IDs
    #[serde(default, deserialize_with = "lowercase_string")]
    pub name: String,

    /// An absolute or relative path to the custom dictionary
    #[serde(default)]
    pub path: String,

    /// Allow adding words to this dictionary
    #[serde(default)]
    pub allow_add_words: bool,

    /// What a relative `path` is resolved against
    #[serde(default, skip_serializing_if = "is_default_relative_to")]
    pub relative_to: RelativeTo,

    /// For internal use to track the codebook.toml that originated this entry
    #[serde(skip)]
    pub config_file_path: Option<Arc<Path>>,

    /// For internal use to track the root of the project the effective
    /// settings apply to, which `relative_to = "project"` resolves against
    #[serde(skip)]
    pub project_root: Option<Arc<Path>>,
}

/// What a custom dictionary's relative `path` is resolved against, set by
/// its `relative_to` key.
#[derive(Debug, Default, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RelativeTo {
    /// The directory of the `codebook.toml` that defines the dictionary
    #[default]
    Config,
    /// The root of the project being checked: the language server's
    /// workspace root, or the CLI's `--root` (the current directory by
    /// default). This lets one definition in the global config find a file
    /// in every project.
    Project,
}

fn is_default_relative_to(value: &RelativeTo) -> bool {
    *value == RelativeTo::default()
}

impl CustomDictionariesEntry {
    /// The word list's absolute path. A relative `path` is resolved against
    /// the directory of the config file that defined the entry or, with
    /// `relative_to = "project"`, against the project root. Without either
    /// (an entry no file defined, or settings loaded for no project) it's
    /// resolved against the current directory. A `~/` prefix expands to the
    /// home directory, as it does for `globalConfigPath`.
    pub fn resolve_full_path(&self) -> Result<PathBuf, io::Error> {
        let path = expand_tilde(&self.path).unwrap_or_else(|| PathBuf::from(&self.path));
        let base_dir = match self.relative_to {
            RelativeTo::Config => self
                .config_file_path
                .as_deref()
                .map(|config_file_path| config_file_path.parent().ok_or(io::ErrorKind::NotFound))
                .transpose()?,
            RelativeTo::Project => self.project_root.as_deref(),
        };
        let full_path = match base_dir {
            Some(base_dir) => base_dir.join(path),
            None => path,
        };

        path::absolute(full_path)
    }
}

/// Compile a user-supplied ignore pattern. Multiline mode is enabled so `^`
/// and `$` match line boundaries.
fn compile_pattern(pattern: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern).multi_line(true).build()
}

/// Deserialize regex strings, compiled at parse time: an invalid pattern is
/// a config parse error, and the spell-check hot path never compiles or
/// validates patterns.
fn regex_vec<'de, D>(deserializer: D) -> Result<Vec<Regex>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Vec::<String>::deserialize(deserializer)?;
    v.into_iter()
        .map(|p| {
            compile_pattern(&p)
                .map_err(|e| serde::de::Error::custom(format!("invalid regex pattern '{p}': {e}")))
        })
        .collect()
}

fn regex_opt_vec<'de, D>(deserializer: D) -> Result<Option<Vec<Regex>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Option::<Vec<String>>::deserialize(deserializer)?;
    v.map(|v| {
        v.into_iter()
            .map(|p| {
                compile_pattern(&p).map_err(|e| {
                    serde::de::Error::custom(format!("invalid regex pattern '{p}': {e}"))
                })
            })
            .collect()
    })
    .transpose()
}

/// Serialize compiled regexes back to their original pattern strings.
fn regexes_as_strings<S>(patterns: &[Regex], serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.collect_seq(patterns.iter().map(Regex::as_str))
}

fn opt_regexes_as_strings<S>(
    patterns: &Option<Vec<Regex>>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match patterns {
        Some(patterns) => regexes_as_strings(patterns, serializer),
        None => serializer.serialize_none(),
    }
}

/// Deserialize glob strings, compiled at parse time: an invalid glob is a
/// config parse error, and path matching never re-compiles patterns.
fn glob_vec<'de, D>(deserializer: D) -> Result<Vec<Pattern>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Vec::<String>::deserialize(deserializer)?;
    v.into_iter()
        .map(|p| {
            Pattern::new(&p)
                .map_err(|e| serde::de::Error::custom(format!("invalid glob pattern '{p}': {e}")))
        })
        .collect()
}

/// Serialize compiled globs back to their original pattern strings.
fn globs_as_strings<S>(patterns: &[Pattern], serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.collect_seq(patterns.iter().map(Pattern::as_str))
}

/// A single `[[overrides]]` block in the config file.
///
/// Word-related fields deserialize through `lowercase_*` so lookups are
/// case-insensitive; paths and regex patterns keep their original casing.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct OverrideBlock {
    /// Required: glob patterns matched against file path relative to project
    /// root, compiled at parse time. Defaulted rather than required so a
    /// block missing `paths` is filtered out with a warning instead of
    /// failing the whole config parse (an invalid glob does fail the parse).
    #[serde(
        default,
        deserialize_with = "glob_vec",
        serialize_with = "globs_as_strings"
    )]
    pub paths: Vec<Pattern>,

    // --- Replace fields (replace the base list entirely) ---
    #[serde(
        default,
        deserialize_with = "lowercase_opt_vec",
        skip_serializing_if = "Option::is_none"
    )]
    pub dictionaries: Option<Vec<String>>,

    #[serde(
        default,
        deserialize_with = "lowercase_opt_vec",
        skip_serializing_if = "Option::is_none"
    )]
    pub words: Option<Vec<String>>,

    #[serde(
        default,
        deserialize_with = "lowercase_opt_vec",
        skip_serializing_if = "Option::is_none"
    )]
    pub flag_words: Option<Vec<String>>,

    #[serde(
        default,
        deserialize_with = "regex_opt_vec",
        serialize_with = "opt_regexes_as_strings",
        skip_serializing_if = "Option::is_none"
    )]
    pub ignore_patterns: Option<Vec<Regex>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_tags: Option<Vec<String>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_tags: Option<Vec<String>>,

    // --- Append fields (append to the resolved list) ---
    #[serde(
        default,
        deserialize_with = "lowercase_opt_vec",
        skip_serializing_if = "Option::is_none"
    )]
    pub extra_dictionaries: Option<Vec<String>>,

    #[serde(
        default,
        deserialize_with = "lowercase_opt_vec",
        skip_serializing_if = "Option::is_none"
    )]
    pub extra_words: Option<Vec<String>>,

    #[serde(
        default,
        deserialize_with = "lowercase_opt_vec",
        skip_serializing_if = "Option::is_none"
    )]
    pub extra_flag_words: Option<Vec<String>>,

    #[serde(
        default,
        deserialize_with = "regex_opt_vec",
        serialize_with = "opt_regexes_as_strings",
        skip_serializing_if = "Option::is_none"
    )]
    pub extra_ignore_patterns: Option<Vec<Regex>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_include_tags: Option<Vec<String>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_exclude_tags: Option<Vec<String>>,
}

fn lowercase_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(String::deserialize(deserializer)?.to_ascii_lowercase())
}

fn lowercase_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Vec::<String>::deserialize(deserializer)?;
    Ok(v.into_iter().map(|s| s.to_ascii_lowercase()).collect())
}

fn lowercase_opt_vec<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Option::<Vec<String>>::deserialize(deserializer)?;
    Ok(v.map(|v| v.into_iter().map(|s| s.to_ascii_lowercase()).collect()))
}

/// Deserialize override blocks, dropping invalid and no-op ones with a warning.
fn valid_overrides<'de, D>(deserializer: D) -> Result<Vec<OverrideBlock>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let blocks = Vec::<OverrideBlock>::deserialize(deserializer)?;
    Ok(blocks
        .into_iter()
        .filter(|o| {
            if !o.is_valid() {
                warn!("Skipping invalid override block (no paths)");
                return false;
            }
            if !o.has_effect() {
                warn!("Skipping no-op override block (no settings specified)");
                return false;
            }
            true
        })
        .collect())
}

/// Deserialize custom dictionary definitions, dropping any without a `name`
/// or `path` with a warning, as invalid override blocks are.
fn valid_custom_dictionaries<'de, D>(
    deserializer: D,
) -> Result<Vec<CustomDictionariesEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let definitions = Vec::<CustomDictionariesEntry>::deserialize(deserializer)?;
    Ok(definitions
        .into_iter()
        .filter(|d| {
            if d.name.is_empty() || d.path.is_empty() {
                warn!("Skipping custom dictionary definition without a name or path");
                return false;
            }
            true
        })
        .collect())
}

impl OverrideBlock {
    /// Returns true if this override block is valid (has at least one path
    /// glob — globs are always valid here, having been compiled at parse time).
    pub fn is_valid(&self) -> bool {
        !self.paths.is_empty()
    }

    /// Check if this override applies to the given relative file path.
    pub fn matches_path(&self, relative_path: &Path) -> bool {
        let path_str = normalize_separators(&relative_path.to_string_lossy());
        self.paths.iter().any(|pattern| pattern.matches(&path_str))
    }

    /// Returns true if any field besides `paths` is set (the override has an effect).
    pub fn has_effect(&self) -> bool {
        self.dictionaries.is_some()
            || self.words.is_some()
            || self.flag_words.is_some()
            || self.ignore_patterns.is_some()
            || self.include_tags.is_some()
            || self.exclude_tags.is_some()
            || self.extra_dictionaries.is_some()
            || self.extra_words.is_some()
            || self.extra_flag_words.is_some()
            || self.extra_ignore_patterns.is_some()
            || self.extra_include_tags.is_some()
            || self.extra_exclude_tags.is_some()
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ConfigSettings {
    /// List of dictionaries to use for spell checking.
    /// Dictionary IDs are language codes (e.g. "en_US") — normalized to
    /// lowercase so lookups are case-insensitive. Word lists keep their
    /// original casing and are compared via unicase::eq.
    #[serde(
        default,
        deserialize_with = "lowercase_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub dictionaries: Vec<String>,

    /// Word lists in local files, usable by name in `dictionaries`
    #[serde(
        default,
        deserialize_with = "valid_custom_dictionaries",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub custom_dictionaries_definitions: Vec<CustomDictionariesEntry>,

    /// Custom allowlist of words
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<String>,

    /// Words that should always be flagged
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flag_words: Vec<String>,

    /// Glob patterns for paths to include
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include_paths: Vec<String>,

    /// Glob patterns for paths to ignore
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_paths: Vec<String>,

    /// Regex patterns for text to ignore, compiled at parse time
    #[serde(
        default,
        deserialize_with = "regex_vec",
        serialize_with = "regexes_as_strings",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub ignore_patterns: Vec<Regex>,

    /// Whether to use global configuration
    #[serde(
        default = "default_use_global",
        skip_serializing_if = "is_default_use_global"
    )]
    pub use_global: bool,

    /// Minimum word length to check (words shorter than this are ignored).
    /// None means "not set" so merging can tell an explicit value — even one
    /// equal to the default — apart from an omitted one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_word_length: Option<usize>,

    /// Tag prefixes to include (if non-empty, only matching tags are checked)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include_tags: Vec<String>,

    /// Tag prefixes to exclude (takes precedence over include_tags)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_tags: Vec<String>,

    /// Scoped configuration overrides
    #[serde(
        default,
        deserialize_with = "valid_overrides",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub overrides: Vec<OverrideBlock>,
}

fn default_use_global() -> bool {
    true
}

fn is_default_use_global(value: &bool) -> bool {
    *value == default_use_global()
}

fn default_min_word_length() -> usize {
    3
}

impl Default for ConfigSettings {
    fn default() -> Self {
        Self {
            dictionaries: vec![],
            custom_dictionaries_definitions: Vec::new(),
            words: Vec::new(),
            flag_words: Vec::new(),
            include_paths: Vec::new(),
            ignore_paths: Vec::new(),
            ignore_patterns: Vec::new(),
            use_global: true,
            min_word_length: None,
            include_tags: Vec::new(),
            exclude_tags: Vec::new(),
            overrides: Vec::new(),
        }
    }
}

impl ConfigSettings {
    /// Merge another config settings into this one, sorting and deduplicating all collections.
    /// Overrides are appended (preserving order: self's overrides first, then other's).
    pub fn merge(&mut self, other: ConfigSettings) {
        // Add items from the other config
        self.dictionaries.extend(other.dictionaries);
        // A custom dictionary the other config defines replaces this one's
        // definition of the same name: project settings have the final say.
        self.custom_dictionaries_definitions.retain(|d| {
            !other
                .custom_dictionaries_definitions
                .iter()
                .any(|o| o.name == d.name)
        });
        self.custom_dictionaries_definitions
            .extend(other.custom_dictionaries_definitions);
        self.words.extend(other.words);
        self.flag_words.extend(other.flag_words);
        self.include_paths.extend(other.include_paths);
        self.ignore_paths.extend(other.ignore_paths);
        self.ignore_patterns.extend(other.ignore_patterns);
        self.include_tags.extend(other.include_tags);
        self.exclude_tags.extend(other.exclude_tags);

        // Append overrides (global first, then project — order matters)
        self.overrides.extend(other.overrides);

        // The use_global setting from the other config is ignored during merging
        // as this is a per-config setting

        // Override min_word_length if the other config sets one explicitly
        if other.min_word_length.is_some() {
            self.min_word_length = other.min_word_length;
        }

        // Sort and deduplicate each collection (but NOT overrides)
        self.sort_and_dedup();
    }

    /// Sort and deduplicate all collections in the config (but not overrides).
    pub fn sort_and_dedup(&mut self) {
        // Sort and deduplicate each Vec. Word lists dedup case-insensitively
        // to match how lookups compare them (unicase::eq).
        sort_and_dedup(&mut self.dictionaries);
        // Definitions dedup by name; the stable sort keeps the first declared.
        sort_and_dedup_by(&mut self.custom_dictionaries_definitions, |d1, d2| {
            d1.name.cmp(&d2.name)
        });
        sort_and_dedup_unicase(&mut self.words);
        sort_and_dedup_unicase(&mut self.flag_words);
        sort_and_dedup(&mut self.include_paths);
        sort_and_dedup(&mut self.ignore_paths);
        sort_and_dedup(&mut self.include_tags);
        sort_and_dedup(&mut self.exclude_tags);
        // Note: overrides are NOT sorted — order matters for resolution.
        // ignore_patterns keep their written order too: they're never added
        // programmatically, and a duplicate pattern is harmless.
    }

    /// Record `config_path` as the file every custom dictionary definition
    /// came from, so relative paths resolve against its directory.
    pub fn set_config_file_paths(&mut self, config_path: &Path) {
        let config_path: Arc<Path> = Arc::from(config_path);
        for definition in &mut self.custom_dictionaries_definitions {
            definition.config_file_path = Some(config_path.clone());
        }
    }

    /// Record `project_root` as the root of the project these settings
    /// apply to, so `relative_to = "project"` paths resolve against it,
    /// whichever config file defined them.
    pub fn set_project_root(&mut self, project_root: &Path) {
        let project_root: Arc<Path> = Arc::from(project_root);
        for definition in &mut self.custom_dictionaries_definitions {
            definition.project_root = Some(project_root.clone());
        }
    }

    /// The custom dictionary defined under `name`, if any. A custom
    /// definition takes precedence over a built-in dictionary of that name.
    pub fn custom_dictionary(&self, name: &str) -> Option<&CustomDictionariesEntry> {
        self.custom_dictionaries_definitions
            .iter()
            .find(|d| d.name == name)
    }

    /// Apply a single override block to this settings (mutates in place).
    /// Replace fields are applied first, then append fields.
    pub fn apply_override(&mut self, over: &OverrideBlock) {
        // Replace fields: fully replace the list
        if let Some(ref v) = over.dictionaries {
            self.dictionaries = v.clone();
        }
        if let Some(ref v) = over.words {
            self.words = v.clone();
        }
        if let Some(ref v) = over.flag_words {
            self.flag_words = v.clone();
        }
        if let Some(ref v) = over.ignore_patterns {
            self.ignore_patterns = v.clone();
        }
        if let Some(ref v) = over.include_tags {
            self.include_tags = v.clone();
        }
        if let Some(ref v) = over.exclude_tags {
            self.exclude_tags = v.clone();
        }

        // Append fields: extend the current list
        if let Some(ref v) = over.extra_dictionaries {
            self.dictionaries.extend(v.clone());
        }
        if let Some(ref v) = over.extra_words {
            self.words.extend(v.clone());
        }
        if let Some(ref v) = over.extra_flag_words {
            self.flag_words.extend(v.clone());
        }
        if let Some(ref v) = over.extra_ignore_patterns {
            self.ignore_patterns.extend(v.clone());
        }
        if let Some(ref v) = over.extra_include_tags {
            self.include_tags.extend(v.clone());
        }
        if let Some(ref v) = over.extra_exclude_tags {
            self.exclude_tags.extend(v.clone());
        }
    }

    /// Resolve the effective settings for a specific file path by applying
    /// every matching override block in order. Returns None when no block
    /// matches (the settings apply unchanged); otherwise a new ConfigSettings
    /// with the overrides applied and the overrides list cleared.
    pub fn resolve_for_path(&self, path: &Path) -> Option<ConfigSettings> {
        let mut matching = self.overrides.iter().filter(|o| o.matches_path(path));
        let first = matching.next()?;

        let mut resolved = ConfigSettings {
            overrides: Vec::new(),
            ..self.clone()
        };
        resolved.apply_override(first);
        for ovr in matching {
            resolved.apply_override(ovr);
        }
        Some(resolved)
    }
}

/// Check if a tag matches a pattern using prefix matching.
/// "comment" matches "comment", "comment.line", "comment.block", etc.
fn tag_matches_pattern(tag: &str, pattern: &str) -> bool {
    tag == pattern || tag.starts_with(pattern) && tag.as_bytes().get(pattern.len()) == Some(&b'.')
}

impl ConfigSettings {
    /// Determine whether a capture tag should be spell-checked based on
    /// include_tags and exclude_tags. exclude_tags takes precedence.
    pub fn should_check_tag(&self, tag: &str) -> bool {
        // exclude_tags takes precedence
        if self
            .exclude_tags
            .iter()
            .any(|p| tag_matches_pattern(tag, p))
        {
            return false;
        }
        // if include_tags is set, tag must match at least one
        if !self.include_tags.is_empty() {
            return self
                .include_tags
                .iter()
                .any(|p| tag_matches_pattern(tag, p));
        }
        true
    }

    /// Insert a word into the allowlist, returning true when it was newly added.
    /// Existing entries differing only in case are treated as duplicates.
    pub fn insert_word(&mut self, word: &str) -> bool {
        if self.words.iter().any(|w| unicase::eq(w.as_str(), word)) {
            return false;
        }
        self.words.push(word.to_string());
        self.words.sort();
        true
    }

    /// Insert a path into the ignore list, returning true when it was newly added.
    pub fn insert_ignore(&mut self, file: &str) -> bool {
        let file = normalize_separators(file);
        if self.ignore_paths.contains(&file) {
            return false;
        }
        self.ignore_paths.push(file);
        self.ignore_paths.sort();
        self.ignore_paths.dedup();
        true
    }

    /// Insert a path into the include list, returning true when it was newly added.
    pub fn insert_include(&mut self, file: &str) -> bool {
        let file = normalize_separators(file);
        if self.include_paths.contains(&file) {
            return false;
        }
        self.include_paths.push(file);
        self.include_paths.sort();
        self.include_paths.dedup();
        true
    }

    /// Resolve configured dictionary IDs, providing a default when none are set.
    pub fn dictionary_ids(&self) -> Vec<String> {
        if self.dictionaries.is_empty() {
            vec!["en_us".to_string()]
        } else {
            self.dictionaries.clone()
        }
    }

    /// Every dictionary ID this config can resolve to for any file: the base
    /// ids plus each override block's `dictionaries` and `extra_dictionaries`.
    /// Sorted and deduped. Used to prefetch dictionaries before a matching
    /// file is ever opened.
    pub fn all_dictionary_ids(&self) -> Vec<String> {
        let mut ids = self.dictionary_ids();
        for block in &self.overrides {
            ids.extend(block.dictionaries.iter().flatten().cloned());
            ids.extend(block.extra_dictionaries.iter().flatten().cloned());
        }
        ids.sort();
        ids.dedup();
        ids
    }

    /// Determine whether a path should be included based on the configured glob patterns.
    pub fn should_include_path(&self, path: &Path) -> bool {
        if self.include_paths.is_empty() {
            return true;
        }
        let path_str = normalize_separators(&path.to_string_lossy());
        match_pattern(&self.include_paths, &path_str)
    }

    /// Determine whether a path should be ignored based on the configured glob patterns.
    pub fn should_ignore_path(&self, path: &Path) -> bool {
        let path_str = normalize_separators(&path.to_string_lossy());
        match_pattern(&self.ignore_paths, &path_str)
    }

    /// Check if a word is explicitly allowed.
    pub fn is_allowed_word(&self, word: &str) -> bool {
        self.words.iter().any(|w| unicase::eq(w.as_str(), word))
    }

    /// Check if a word should be flagged.
    pub fn should_flag_word(&self, word: &str) -> bool {
        self.flag_words
            .iter()
            .any(|w| unicase::eq(w.as_str(), word))
    }

    /// Retrieve the configured minimum word length.
    pub fn min_word_length(&self) -> usize {
        self.min_word_length.unwrap_or_else(default_min_word_length)
    }
}

fn match_pattern(patterns: &[String], path_str: &str) -> bool {
    patterns.iter().any(|pattern| {
        Pattern::new(pattern)
            .map(|p| p.matches(path_str))
            .unwrap_or(false)
    })
}

/// Config globs always use `/` as the separator, like `.gitignore`, so on
/// Windows native `\` separators are normalized to `/`, both for paths being
/// matched and for paths stored as glob entries. Stored entries especially
/// must use `/` to stay portable: in a pattern `\` is a literal character on
/// Unix, so an entry written with backslashes on Windows would silently stop
/// matching when the config is shared to WSL/macOS/Linux.
/// On Unix `\` is an ordinary filename character and paths are left alone.
fn normalize_separators(path_str: &str) -> String {
    if cfg!(windows) {
        path_str.replace('\\', "/")
    } else {
        path_str.to_string()
    }
}

/// Helper function to sort and deduplicate a Vec of strings
fn sort_and_dedup(vec: &mut Vec<String>) {
    vec.sort();
    vec.dedup();
}

fn sort_and_dedup_by<T, F>(vec: &mut Vec<T>, f: F)
where
    F: Fn(&T, &T) -> std::cmp::Ordering,
{
    vec.sort_by(&f);
    vec.dedup_by(|d1, d2| f(d1, d2) == std::cmp::Ordering::Equal);
}

/// Sort and deduplicate a word list, treating entries that differ only in case
/// as duplicates (the first occurrence in sort order wins).
fn sort_and_dedup_unicase(vec: &mut Vec<String>) {
    vec.sort_by(|a, b| {
        unicase::UniCase::new(a.as_str())
            .cmp(&unicase::UniCase::new(b.as_str()))
            .then_with(|| a.cmp(b))
    });
    vec.dedup_by(|a, b| unicase::eq(a.as_str(), b.as_str()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pat(pattern: &str) -> Regex {
        compile_pattern(pattern).unwrap()
    }

    fn glob(pattern: &str) -> Pattern {
        Pattern::new(pattern).unwrap()
    }

    /// Regexes don't implement PartialEq; compare them by pattern string.
    fn pattern_strings(patterns: &[Regex]) -> Vec<&str> {
        patterns.iter().map(Regex::as_str).collect()
    }

    fn build_fake_custom_dict(name: &str) -> CustomDictionariesEntry {
        CustomDictionariesEntry {
            name: name.into(),
            path: name.into(),
            ..Default::default()
        }
    }

    fn custom_dict_names(settings: &ConfigSettings) -> Vec<&str> {
        settings
            .custom_dictionaries_definitions
            .iter()
            .map(|d| d.name.as_str())
            .collect()
    }

    #[test]
    fn test_ignore_pattern_is_multiline() {
        let pattern = pat(r"^vim\..*");
        let text = "let x = 1\nvim.opt.showmode = false\nlet y = 2";

        let m = pattern.find(text).unwrap();
        assert_eq!(m.as_str(), "vim.opt.showmode = false");
    }

    #[test]
    fn test_invalid_ignore_pattern_fails_deserialization() {
        let toml_str = r#"
        ignore_patterns = ["valid.*", "[invalid"]
        "#;

        let err = toml::from_str::<ConfigSettings>(toml_str).unwrap_err();
        assert!(err.to_string().contains("invalid regex pattern '[invalid'"));
    }

    #[test]
    fn test_invalid_override_glob_fails_deserialization() {
        let toml_str = r#"
        [[overrides]]
        paths = ["docs/[invalid"]
        extra_words = ["test"]
        "#;

        let err = toml::from_str::<ConfigSettings>(toml_str).unwrap_err();
        assert!(
            err.to_string()
                .contains("invalid glob pattern 'docs/[invalid'")
        );
    }

    #[test]
    fn test_ignore_pattern_serializes_as_string() {
        let settings = ConfigSettings {
            ignore_patterns: vec![pat(r"^```.*$")],
            ..Default::default()
        };

        let toml_str = toml::to_string(&settings).unwrap();
        assert!(toml_str.contains(r#"ignore_patterns = ["^```.*$"]"#));
    }

    #[test]
    fn test_default() {
        let config = ConfigSettings::default();
        assert_eq!(config.dictionaries, Vec::<String>::new());
        assert_eq!(config.words, Vec::<String>::new());
        assert_eq!(config.flag_words, Vec::<String>::new());
        assert_eq!(config.include_paths, Vec::<String>::new());
        assert_eq!(config.ignore_paths, Vec::<String>::new());
        assert!(config.ignore_patterns.is_empty());
        assert!(config.use_global);
        assert_eq!(config.min_word_length, None);
        assert_eq!(config.min_word_length(), 3);
        assert!(config.overrides.is_empty());
    }

    #[test]
    fn test_deserialization() {
        let toml_str = r#"
        dictionaries = ["EN_US", "en_GB"]
        words = ["CodeBook", "Rust", "Апгрейдить"]
        flag_words = ["TODO", "FIXME", "Ошибка"]
        include_paths = ["src/**/*.rs", "lib/"]
        ignore_paths = ["**/*.md", "target/"]
        ignore_patterns = ["^```.*$", "^//.*$"]
        use_global = false
        "#;

        let config: ConfigSettings = toml::from_str(toml_str).unwrap();

        assert_eq!(config.dictionaries, vec!["en_us", "en_gb"]);
        assert_eq!(config.words, vec!["CodeBook", "Rust", "Апгрейдить"]);
        assert_eq!(config.flag_words, vec!["TODO", "FIXME", "Ошибка"]);
        assert_eq!(config.include_paths, vec!["src/**/*.rs", "lib/"]);
        assert_eq!(config.ignore_paths, vec!["**/*.md", "target/"]);

        assert_eq!(
            pattern_strings(&config.ignore_patterns),
            ["^```.*$", "^//.*$"]
        );

        assert!(!config.use_global);
    }

    #[test]
    fn test_min_word_length_deserialization() {
        // Test with explicit value
        let toml_str = r#"
        min_word_length = 2
        "#;
        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        assert_eq!(config.min_word_length, Some(2));
        assert_eq!(config.min_word_length(), 2);

        // Test with default value (when not specified)
        let toml_str = r#"
        dictionaries = ["en_us"]
        "#;
        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        assert_eq!(config.min_word_length, None);
        assert_eq!(config.min_word_length(), 3);
    }

    #[test]
    fn test_serialization() {
        let config = ConfigSettings {
            dictionaries: vec!["en_us".to_string()],
            words: vec!["rust".to_string()],
            ..Default::default()
        };

        let serialized = toml::to_string(&config).unwrap();
        assert!(serialized.contains("dictionaries = [\"en_us\"]"));
        assert!(serialized.contains("words = [\"rust\"]"));
        // Defaults should not be there
        assert!(!serialized.contains("use_global = true"));
        assert!(!serialized.contains("min_word_length = 3"));
    }

    #[test]
    fn test_serialization_roundtrip_include_paths() {
        let config = ConfigSettings {
            include_paths: vec!["src/**/*.rs".to_string(), "lib/".to_string()],
            ..Default::default()
        };

        let serialized = toml::to_string(&config).unwrap();
        assert!(serialized.contains("include_paths"));

        let deserialized: ConfigSettings = toml::from_str(&serialized).unwrap();
        assert_eq!(deserialized.include_paths, vec!["src/**/*.rs", "lib/"]);
    }

    #[test]
    fn test_merge() {
        let mut duplicate_custom_dict = build_fake_custom_dict("duplicate");

        let mut base = ConfigSettings {
            dictionaries: vec!["en_us".to_string()],
            custom_dictionaries_definitions: vec![
                build_fake_custom_dict("base_unique"),
                duplicate_custom_dict.clone(),
            ],
            words: vec!["codebook".to_string()],
            flag_words: vec!["todo".to_string()],
            include_paths: vec!["src/".to_string()],
            ignore_paths: vec!["**/*.md".to_string()],
            ignore_patterns: vec![pat("^```.*$")],
            use_global: true,
            min_word_length: Some(3),
            ..Default::default()
        };

        // Flip allow_add_words, to tell the two definitions of the same name apart
        duplicate_custom_dict.allow_add_words = !duplicate_custom_dict.allow_add_words;

        let other = ConfigSettings {
            dictionaries: vec!["en_gb".to_string(), "en_us".to_string()],
            custom_dictionaries_definitions: vec![
                duplicate_custom_dict.clone(),
                build_fake_custom_dict("other_unique"),
            ],
            words: vec!["rust".to_string()],
            flag_words: vec!["fixme".to_string()],
            include_paths: vec!["lib/".to_string(), "src/".to_string()],
            ignore_paths: vec!["target/".to_string()],
            ignore_patterns: vec![pat("^//.*$")],
            use_global: false,
            min_word_length: Some(2),
            ..Default::default()
        };

        base.merge(other);

        // After merging and deduplicating, we should have combined items
        assert_eq!(base.dictionaries, vec!["en_gb", "en_us"]);
        assert_eq!(
            custom_dict_names(&base),
            vec!["base_unique", "duplicate", "other_unique"]
        );
        // The other (project) config's definition of a shared name wins
        assert_eq!(
            base.custom_dictionary("duplicate"),
            Some(&duplicate_custom_dict)
        );
        assert_eq!(base.words, vec!["codebook", "rust"]);
        assert_eq!(base.flag_words, vec!["fixme", "todo"]);
        assert_eq!(base.include_paths, vec!["lib/", "src/"]);
        assert_eq!(base.ignore_paths, vec!["**/*.md", "target/"]);

        // Patterns keep their order: base's first, then other's
        assert_eq!(
            pattern_strings(&base.ignore_patterns),
            ["^```.*$", "^//.*$"]
        );

        // use_global from the base should be preserved
        assert!(base.use_global);
        // min_word_length from other should override base (since it's explicitly set)
        assert_eq!(base.min_word_length, Some(2));
    }

    #[test]
    fn test_merge_min_word_length_default() {
        let mut base = ConfigSettings {
            dictionaries: vec!["en_us".to_string()],
            min_word_length: Some(5),
            ..Default::default()
        };

        let other = ConfigSettings {
            dictionaries: vec!["en_gb".to_string()],
            min_word_length: None, // not set
            ..Default::default()
        };

        base.merge(other);

        // min_word_length from base should be preserved when other doesn't set it
        assert_eq!(base.min_word_length, Some(5));
    }

    #[test]
    fn test_merge_min_word_length_explicit_default_wins() {
        let mut base = ConfigSettings {
            min_word_length: Some(5),
            ..Default::default()
        };

        let other = ConfigSettings {
            // Explicitly set to the default value — should still override
            min_word_length: Some(3),
            ..Default::default()
        };

        base.merge(other);

        assert_eq!(base.min_word_length, Some(3));
    }

    #[test]
    fn test_sort_and_dedup() {
        let mut config = ConfigSettings {
            dictionaries: vec![
                "en_gb".to_string(),
                "en_us".to_string(),
                "en_gb".to_string(),
            ],
            custom_dictionaries_definitions: vec![
                build_fake_custom_dict("custom_1"),
                build_fake_custom_dict("custom_2"),
                build_fake_custom_dict("custom_1"),
            ],
            words: vec![
                "rust".to_string(),
                "codebook".to_string(),
                "rust".to_string(),
            ],
            flag_words: vec!["fixme".to_string(), "todo".to_string(), "fixme".to_string()],
            include_paths: vec![],
            ignore_paths: vec![
                "target/".to_string(),
                "**/*.md".to_string(),
                "target/".to_string(),
            ],
            ignore_patterns: vec![pat("^//.*$"), pat("^```.*$"), pat("^//.*$")],
            use_global: true,
            min_word_length: Some(3),
            ..Default::default()
        };

        config.sort_and_dedup();

        assert_eq!(config.dictionaries, vec!["en_gb", "en_us"]);
        assert_eq!(custom_dict_names(&config), vec!["custom_1", "custom_2"]);
        assert_eq!(config.words, vec!["codebook", "rust"]);
        assert_eq!(config.flag_words, vec!["fixme", "todo"]);
        assert_eq!(config.ignore_paths, vec!["**/*.md", "target/"]);

        // Patterns are not sorted or deduplicated: they keep their written order
        assert_eq!(
            pattern_strings(&config.ignore_patterns),
            ["^//.*$", "^```.*$", "^//.*$"]
        );
    }

    #[test]
    fn test_use_global_default() {
        let toml_str = r#"
        dictionaries = ["EN_US"]
        "#;

        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        assert!(config.use_global);
    }

    #[test]
    fn test_empty_deserialization() {
        let toml_str = "";
        let config: ConfigSettings = toml::from_str(toml_str).unwrap();

        // ConfigSettings has no PartialEq (Regex doesn't compare); an empty
        // config and the default both serialize to nothing.
        assert_eq!(
            toml::to_string(&config).unwrap(),
            toml::to_string(&ConfigSettings::default()).unwrap()
        );
    }

    #[test]
    fn test_unicode_words_ignore_case() {
        let mut config = ConfigSettings::default();

        assert!(config.insert_word("Апгрейдить"));
        assert!(!config.insert_word("апгрейдить"));
        assert_eq!(config.words, vec!["Апгрейдить"]);
        assert!(config.is_allowed_word("АПГРЕЙДИТЬ"));
        assert!(config.is_allowed_word("апгрейдить"));

        config.flag_words.push("ошибка".to_string());
        assert!(config.should_flag_word("Ошибка"));
    }

    #[test]
    fn test_include_tags_deserialization() {
        let toml_str = r#"
        include_tags = ["comment", "string"]
        "#;
        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        assert_eq!(config.include_tags, vec!["comment", "string"]);
        assert!(config.exclude_tags.is_empty());
    }

    #[test]
    fn test_exclude_tags_deserialization() {
        let toml_str = r#"
        exclude_tags = ["identifier.variable", "identifier.parameter"]
        "#;
        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        assert!(config.include_tags.is_empty());
        assert_eq!(
            config.exclude_tags,
            vec!["identifier.variable", "identifier.parameter"]
        );
    }

    #[test]
    fn test_tags_default_empty() {
        let config = ConfigSettings::default();
        assert!(config.include_tags.is_empty());
        assert!(config.exclude_tags.is_empty());
    }

    #[test]
    fn test_tags_serialization_omitted_when_empty() {
        let config = ConfigSettings::default();
        let serialized = toml::to_string(&config).unwrap();
        assert!(!serialized.contains("include_tags"));
        assert!(!serialized.contains("exclude_tags"));
    }

    #[test]
    fn test_tags_serialization_present_when_set() {
        let config = ConfigSettings {
            include_tags: vec!["comment".to_string()],
            ..Default::default()
        };
        let serialized = toml::to_string(&config).unwrap();
        assert!(serialized.contains("include_tags"));
    }

    #[test]
    fn test_tags_merge() {
        let mut base = ConfigSettings {
            include_tags: vec!["comment".to_string()],
            exclude_tags: vec!["identifier.type".to_string()],
            ..Default::default()
        };
        let other = ConfigSettings {
            include_tags: vec!["string".to_string(), "comment".to_string()],
            exclude_tags: vec!["identifier.module".to_string()],
            ..Default::default()
        };
        base.merge(other);
        assert_eq!(base.include_tags, vec!["comment", "string"]);
        assert_eq!(
            base.exclude_tags,
            vec!["identifier.module", "identifier.type"]
        );
    }

    #[test]
    fn test_should_check_tag_no_filters() {
        let config = ConfigSettings::default();
        assert!(config.should_check_tag("comment"));
        assert!(config.should_check_tag("string"));
        assert!(config.should_check_tag("identifier.function"));
    }

    #[test]
    fn test_should_check_tag_include_only() {
        let config = ConfigSettings {
            include_tags: vec!["comment".to_string(), "string".to_string()],
            ..Default::default()
        };
        assert!(config.should_check_tag("comment"));
        assert!(config.should_check_tag("comment.line"));
        assert!(config.should_check_tag("comment.block"));
        assert!(config.should_check_tag("string"));
        assert!(config.should_check_tag("string.special"));
        assert!(!config.should_check_tag("identifier"));
        assert!(!config.should_check_tag("identifier.function"));
    }

    #[test]
    fn test_should_check_tag_exclude_only() {
        let config = ConfigSettings {
            exclude_tags: vec!["identifier.variable".to_string()],
            ..Default::default()
        };
        assert!(config.should_check_tag("comment"));
        assert!(config.should_check_tag("identifier.function"));
        assert!(!config.should_check_tag("identifier.variable"));
    }

    #[test]
    fn test_should_check_tag_both_include_and_exclude() {
        // include comments and strings, but exclude string.heredoc
        let config = ConfigSettings {
            include_tags: vec!["comment".to_string(), "string".to_string()],
            exclude_tags: vec!["string.heredoc".to_string()],
            ..Default::default()
        };
        assert!(config.should_check_tag("comment"));
        assert!(config.should_check_tag("comment.line"));
        assert!(config.should_check_tag("string"));
        assert!(config.should_check_tag("string.special"));
        assert!(!config.should_check_tag("string.heredoc"));
        assert!(!config.should_check_tag("identifier.function"));
    }

    #[test]
    fn test_should_check_tag_exclude_prefix() {
        // Excluding "identifier" should exclude all identifier sub-tags
        let config = ConfigSettings {
            exclude_tags: vec!["identifier".to_string()],
            ..Default::default()
        };
        assert!(config.should_check_tag("comment"));
        assert!(config.should_check_tag("string"));
        assert!(!config.should_check_tag("identifier"));
        assert!(!config.should_check_tag("identifier.function"));
        assert!(!config.should_check_tag("identifier.type"));
    }

    #[test]
    fn test_partial_deserialization() {
        let toml_str = r#"
        dictionaries = ["EN_US"]
        words = ["CodeBook"]
        "#;

        let config: ConfigSettings = toml::from_str(toml_str).unwrap();

        assert_eq!(config.dictionaries, vec!["en_us"]);
        assert_eq!(config.words, vec!["CodeBook"]);
        assert_eq!(config.flag_words, Vec::<String>::new());
        assert_eq!(config.ignore_paths, Vec::<String>::new());
        assert!(config.ignore_patterns.is_empty());
        assert!(config.use_global);
    }

    // --- Custom dictionary tests ---

    #[test]
    fn test_custom_dictionaries_deserialization() {
        let toml_str = r#"
        dictionaries = ["en_us", "Project"]

        [[custom_dictionaries_definitions]]
        name = "Project"
        path = "./project-words.txt"
        allow_add_words = true

        [[custom_dictionaries_definitions]]
        name = "no_path"

        [[custom_dictionaries_definitions]]
        path = "no-name.txt"
        "#;

        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        // Names are lowercased like dictionary ids; blocks without a name or
        // path are dropped
        assert_eq!(
            config.custom_dictionaries_definitions,
            vec![CustomDictionariesEntry {
                name: "project".to_string(),
                path: "./project-words.txt".to_string(),
                allow_add_words: true,
                config_file_path: None,
                ..Default::default()
            }]
        );
        assert!(config.custom_dictionary("project").is_some());
        assert_eq!(config.dictionary_ids(), vec!["en_us", "project"]);
    }

    #[test]
    fn test_custom_dictionaries_serialization_roundtrip() {
        let config = ConfigSettings {
            dictionaries: vec!["en_us".to_string(), "project".to_string()],
            custom_dictionaries_definitions: vec![CustomDictionariesEntry {
                name: "project".to_string(),
                path: "words.txt".to_string(),
                allow_add_words: true,
                config_file_path: Some(Arc::from(Path::new("/somewhere/codebook.toml"))),
                ..Default::default()
            }],
            words: vec!["codebook".to_string()],
            ..Default::default()
        };

        let serialized = toml::to_string_pretty(&config).unwrap();
        assert!(serialized.contains("[[custom_dictionaries_definitions]]"));
        // The originating file is internal and never written out
        assert!(!serialized.contains("somewhere"));

        let deserialized: ConfigSettings = toml::from_str(&serialized).unwrap();
        assert_eq!(deserialized.words, vec!["codebook"]);
        assert_eq!(
            deserialized.custom_dictionaries_definitions[0],
            CustomDictionariesEntry {
                config_file_path: None,
                ..config.custom_dictionaries_definitions[0].clone()
            }
        );
    }

    #[test]
    fn test_custom_dictionary_path_resolution() {
        let config_dir = std::env::temp_dir().join("codebook-project");
        let mut settings: ConfigSettings = toml::from_str(
            r#"
            [[custom_dictionaries_definitions]]
            name = "relative"
            path = "./words/relative.txt"
            "#,
        )
        .unwrap();

        // Without a file to resolve against, the current directory is used
        assert_eq!(
            settings.custom_dictionaries_definitions[0]
                .resolve_full_path()
                .unwrap(),
            path::absolute("./words/relative.txt").unwrap()
        );

        // Relative paths resolve against the directory of the defining file
        settings.set_config_file_paths(&config_dir.join("codebook.toml"));
        assert_eq!(
            settings.custom_dictionaries_definitions[0]
                .resolve_full_path()
                .unwrap(),
            path::absolute(config_dir.join("words").join("relative.txt")).unwrap()
        );

        // Absolute paths are used as-is
        let absolute = std::env::temp_dir().join("absolute.txt");
        settings.custom_dictionaries_definitions[0].path = absolute.to_string_lossy().into();
        assert_eq!(
            settings.custom_dictionaries_definitions[0]
                .resolve_full_path()
                .unwrap(),
            absolute
        );

        // `~/` is the home directory
        settings.custom_dictionaries_definitions[0].path = "~/words.txt".to_string();
        assert_eq!(
            settings.custom_dictionaries_definitions[0]
                .resolve_full_path()
                .unwrap(),
            dirs::home_dir().unwrap().join("words.txt")
        );
    }

    #[test]
    fn test_custom_dictionary_relative_to_deserialization() {
        let config: ConfigSettings = toml::from_str(
            r#"
            [[custom_dictionaries_definitions]]
            name = "default"
            path = "default.txt"

            [[custom_dictionaries_definitions]]
            name = "config"
            path = "config.txt"
            relative_to = "config"

            [[custom_dictionaries_definitions]]
            name = "project"
            path = "project.txt"
            relative_to = "project"
            "#,
        )
        .unwrap();
        let relative_to = |name: &str| config.custom_dictionary(name).unwrap().relative_to;
        assert_eq!(relative_to("default"), RelativeTo::Config);
        assert_eq!(relative_to("config"), RelativeTo::Config);
        assert_eq!(relative_to("project"), RelativeTo::Project);

        // An unknown value is a config error, like an invalid glob, rather
        // than a path silently resolved against the wrong directory
        let error = toml::from_str::<ConfigSettings>(
            r#"
            [[custom_dictionaries_definitions]]
            name = "typo"
            path = "typo.txt"
            relative_to = "workspace"
            "#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("unknown variant `workspace`"));
    }

    #[test]
    fn test_custom_dictionary_relative_to_serialization_roundtrip() {
        let project_root: Arc<Path> = Arc::from(Path::new("/projects/somewhere"));
        let config = ConfigSettings {
            custom_dictionaries_definitions: vec![
                CustomDictionariesEntry {
                    name: "config_words".to_string(),
                    path: "words.txt".to_string(),
                    project_root: Some(project_root.clone()),
                    ..Default::default()
                },
                CustomDictionariesEntry {
                    name: "project_words".to_string(),
                    path: ".vscode/ltex.dictionary.en-US.txt".to_string(),
                    relative_to: RelativeTo::Project,
                    project_root: Some(project_root),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let serialized = toml::to_string_pretty(&config).unwrap();
        // The default is left out, and the project root is internal
        assert_eq!(serialized.matches("relative_to").count(), 1);
        assert!(serialized.contains(r#"relative_to = "project""#));
        assert!(!serialized.contains("somewhere"));

        let deserialized: ConfigSettings = toml::from_str(&serialized).unwrap();
        let without_project_root = |definitions: &[CustomDictionariesEntry]| {
            definitions
                .iter()
                .map(|d| CustomDictionariesEntry {
                    project_root: None,
                    ..d.clone()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            deserialized.custom_dictionaries_definitions,
            without_project_root(&config.custom_dictionaries_definitions)
        );
    }

    #[test]
    fn test_custom_dictionary_project_relative_resolution() {
        let config_dir = std::env::temp_dir().join("codebook-global");
        let project_dir = std::env::temp_dir().join("codebook-project");
        let mut settings: ConfigSettings = toml::from_str(
            r#"
            [[custom_dictionaries_definitions]]
            name = "config"
            path = "words.txt"

            [[custom_dictionaries_definitions]]
            name = "project"
            path = ".vscode/ltex.dictionary.en-US.txt"
            relative_to = "project"
            "#,
        )
        .unwrap();
        settings.set_config_file_paths(&config_dir.join("codebook.toml"));
        let resolve = |settings: &ConfigSettings, name: &str| {
            settings
                .custom_dictionary(name)
                .unwrap()
                .resolve_full_path()
                .unwrap()
        };

        // Without a project root, a project-relative path falls back to the
        // current directory, as a path no file defined does
        assert_eq!(
            resolve(&settings, "project"),
            path::absolute(".vscode/ltex.dictionary.en-US.txt").unwrap()
        );

        settings.set_project_root(&project_dir);
        assert_eq!(
            resolve(&settings, "project"),
            path::absolute(project_dir.join(".vscode/ltex.dictionary.en-US.txt")).unwrap()
        );
        // The default still resolves against the defining config file
        assert_eq!(
            resolve(&settings, "config"),
            path::absolute(config_dir.join("words.txt")).unwrap()
        );

        // Absolute and `~/` paths ignore the project root
        let absolute = std::env::temp_dir().join("absolute.txt");
        settings.custom_dictionaries_definitions[1].path = absolute.to_string_lossy().into();
        assert_eq!(resolve(&settings, "project"), absolute);
        settings.custom_dictionaries_definitions[1].path = "~/words.txt".to_string();
        assert_eq!(
            resolve(&settings, "project"),
            dirs::home_dir().unwrap().join("words.txt")
        );
    }

    // --- Override tests ---

    #[test]
    fn test_override_block_deserialization() {
        let toml_str = r#"
        words = ["base"]

        [[overrides]]
        paths = ["**/*.md"]
        extra_words = ["Markdown"]
        dictionaries = ["EN_GB"]
        "#;

        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        assert_eq!(config.overrides.len(), 1);
        let ovr = &config.overrides[0];
        assert_eq!(ovr.paths, vec![glob("**/*.md")]);
        assert_eq!(ovr.extra_words, Some(vec!["markdown".to_string()])); // lowercased
        assert_eq!(ovr.dictionaries, Some(vec!["en_gb".to_string()])); // lowercased
        assert_eq!(ovr.words, None);
        assert!(ovr.ignore_patterns.is_none());
    }

    #[test]
    fn test_override_block_empty_paths_skipped() {
        let toml_str = r#"
        [[overrides]]
        paths = []
        extra_words = ["test"]
        "#;

        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        assert!(config.overrides.is_empty());
    }

    #[test]
    fn test_override_block_no_effect_skipped() {
        let toml_str = r#"
        [[overrides]]
        paths = ["**/*.md"]
        "#;

        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        assert!(config.overrides.is_empty());
    }

    #[test]
    fn test_override_matches_path() {
        let ovr = OverrideBlock {
            paths: vec![glob("**/*.md"), glob("docs/**/*")],
            extra_words: Some(vec!["test".to_string()]),
            ..OverrideBlock::default_for_test()
        };

        assert!(ovr.matches_path(Path::new("README.md")));
        assert!(ovr.matches_path(Path::new("src/guide.md")));
        assert!(ovr.matches_path(Path::new("docs/api/index.html")));
        assert!(!ovr.matches_path(Path::new("src/main.rs")));
    }

    #[cfg(windows)]
    #[test]
    fn test_override_matches_backslash_path_on_windows() {
        let ovr = OverrideBlock {
            paths: vec![glob("docs/**/*")],
            extra_words: Some(vec!["test".to_string()]),
            ..OverrideBlock::default_for_test()
        };

        assert!(ovr.matches_path(Path::new(r"docs\api\guide.md")));
    }

    #[cfg(windows)]
    #[test]
    fn test_ignore_and_include_match_backslash_paths_on_windows() {
        let settings = ConfigSettings {
            include_paths: vec!["src/**/*.rs".to_string()],
            ignore_paths: vec!["target/**/*".to_string()],
            ..Default::default()
        };

        assert!(settings.should_include_path(Path::new(r"src\main.rs")));
        assert!(settings.should_ignore_path(Path::new(r"target\debug\build")));
    }

    #[cfg(windows)]
    #[test]
    fn test_insert_ignore_normalizes_separators_on_windows() {
        let mut settings = ConfigSettings::default();

        // Stored entries become glob patterns and must use `/` so they stay
        // portable when the config is shared with Unix platforms.
        assert!(settings.insert_ignore(r"src\notes.md"));
        assert_eq!(settings.ignore_paths, vec!["src/notes.md"]);
        assert!(settings.should_ignore_path(Path::new(r"src\notes.md")));
    }

    #[cfg(not(windows))]
    #[test]
    fn test_backslash_is_not_a_separator_on_unix() {
        let mut settings = ConfigSettings::default();

        // On Unix `\` is an ordinary filename character and is preserved.
        assert!(settings.insert_ignore(r"weird\name.md"));
        assert_eq!(settings.ignore_paths, vec![r"weird\name.md"]);
    }

    #[test]
    fn test_override_tags() {
        let toml_str = r#"
        exclude_tags = ["comment.doc"]

        [[overrides]]
        paths = ["codebook.toml"]
        exclude_tags = ["string"]

        [[overrides]]
        paths = ["docs/**"]
        include_tags = ["comment"]
        extra_exclude_tags = ["comment.line"]

        [[overrides]]
        paths = ["src/**"]
        extra_include_tags = ["string"]
        "#;
        let config: ConfigSettings = toml::from_str(toml_str).unwrap();
        assert_eq!(config.overrides.len(), 3);

        // Replace: the base exclude list is swapped out, not extended
        let toml_file = config.resolve_for_path(Path::new("codebook.toml")).unwrap();
        assert_eq!(toml_file.exclude_tags, vec!["string"]);
        assert!(!toml_file.should_check_tag("string"));
        assert!(toml_file.should_check_tag("comment"));
        assert!(toml_file.should_check_tag("comment.doc"));

        // Replace one list, append to the other
        let docs = config.resolve_for_path(Path::new("docs/guide.md")).unwrap();
        assert_eq!(docs.include_tags, vec!["comment"]);
        assert_eq!(docs.exclude_tags, vec!["comment.doc", "comment.line"]);
        assert!(docs.should_check_tag("comment.block"));
        assert!(!docs.should_check_tag("comment.line"));
        assert!(!docs.should_check_tag("string"));

        // Append to an empty list
        let src = config.resolve_for_path(Path::new("src/main.rs")).unwrap();
        assert_eq!(src.include_tags, vec!["string"]);

        // Unmatched paths keep the base settings
        assert!(config.resolve_for_path(Path::new("README.md")).is_none());
    }

    #[test]
    fn test_apply_override_replace() {
        let mut settings = ConfigSettings {
            words: vec!["alpha".to_string(), "beta".to_string()],
            ..Default::default()
        };

        let over = OverrideBlock {
            paths: vec![glob("**/*.md")],
            words: Some(vec!["gamma".to_string()]),
            ..OverrideBlock::default_for_test()
        };

        settings.apply_override(&over);
        assert_eq!(settings.words, vec!["gamma"]);
    }

    #[test]
    fn test_apply_override_append() {
        let mut settings = ConfigSettings {
            words: vec!["alpha".to_string(), "beta".to_string()],
            ..Default::default()
        };

        let ovr = OverrideBlock {
            paths: vec![glob("**/*.md")],
            extra_words: Some(vec!["gamma".to_string()]),
            ..OverrideBlock::default_for_test()
        };

        settings.apply_override(&ovr);
        assert_eq!(settings.words, vec!["alpha", "beta", "gamma"]);
    }

    #[test]
    fn test_apply_override_replace_then_append() {
        let mut settings = ConfigSettings {
            words: vec!["alpha".to_string(), "beta".to_string()],
            ..Default::default()
        };

        let ovr = OverrideBlock {
            paths: vec![glob("**/*.md")],
            words: Some(vec!["gamma".to_string()]),
            extra_words: Some(vec!["delta".to_string()]),
            ..OverrideBlock::default_for_test()
        };

        settings.apply_override(&ovr);
        assert_eq!(settings.words, vec!["gamma", "delta"]);
    }

    #[test]
    fn test_apply_override_no_change() {
        let mut settings = ConfigSettings {
            words: vec!["alpha".to_string()],
            dictionaries: vec!["en_us".to_string()],
            ..Default::default()
        };

        let over = OverrideBlock {
            paths: vec![glob("**/*.md")],
            extra_flag_words: Some(vec!["hack".to_string()]),
            ..OverrideBlock::default_for_test()
        };

        settings.apply_override(&over);
        // words and dictionaries unchanged
        assert_eq!(settings.words, vec!["alpha"]);
        assert_eq!(settings.dictionaries, vec!["en_us"]);
        // flag_words changed
        assert_eq!(settings.flag_words, vec!["hack"]);
    }

    #[test]
    fn test_resolve_for_path_no_match() {
        let settings = ConfigSettings {
            words: vec!["base".to_string()],
            overrides: vec![OverrideBlock {
                paths: vec![glob("**/*.md")],
                extra_words: Some(vec!["markdown".to_string()]),
                ..OverrideBlock::default_for_test()
            }],
            ..Default::default()
        };

        assert!(
            settings
                .resolve_for_path(Path::new("src/main.rs"))
                .is_none()
        );
    }

    #[test]
    fn test_resolve_for_path_single_match() {
        let settings = ConfigSettings {
            words: vec!["base".to_string()],
            overrides: vec![OverrideBlock {
                paths: vec![glob("**/*.md")],
                extra_words: Some(vec!["markdown".to_string()]),
                ..OverrideBlock::default_for_test()
            }],
            ..Default::default()
        };

        let resolved = settings.resolve_for_path(Path::new("README.md")).unwrap();
        assert_eq!(resolved.words, vec!["base", "markdown"]);
        assert!(resolved.overrides.is_empty());
    }

    #[test]
    fn test_resolve_for_path_multiple_matches() {
        let settings = ConfigSettings {
            words: vec!["base".to_string()],
            overrides: vec![
                OverrideBlock {
                    paths: vec![glob("**/*.md")],
                    extra_words: Some(vec!["markdown".to_string()]),
                    ..OverrideBlock::default_for_test()
                },
                OverrideBlock {
                    paths: vec![glob("docs/**/*")],
                    extra_words: Some(vec!["documentation".to_string()]),
                    ..OverrideBlock::default_for_test()
                },
            ],
            ..Default::default()
        };

        let resolved = settings
            .resolve_for_path(Path::new("docs/guide.md"))
            .unwrap();
        assert_eq!(resolved.words, vec!["base", "markdown", "documentation"]);
    }

    #[test]
    fn test_resolve_for_path_replace_overrides_base() {
        let settings = ConfigSettings {
            dictionaries: vec!["en_us".to_string()],
            overrides: vec![OverrideBlock {
                paths: vec![glob("docs/de/**/*")],
                dictionaries: Some(vec!["de".to_string()]),
                extra_words: Some(vec!["codebook".to_string()]),
                ..OverrideBlock::default_for_test()
            }],
            ..Default::default()
        };

        let resolved = settings
            .resolve_for_path(Path::new("docs/de/guide.md"))
            .unwrap();
        assert_eq!(resolved.dictionaries, vec!["de"]);
        assert_eq!(resolved.words, vec!["codebook"]);
    }

    #[test]
    fn test_all_dictionary_ids_unions_base_and_overrides() {
        let settings = ConfigSettings {
            dictionaries: vec!["en_us".to_string(), "es".to_string()],
            overrides: vec![
                OverrideBlock {
                    paths: vec![glob("docs/**")],
                    dictionaries: Some(vec!["de".to_string(), "en_us".to_string()]),
                    ..OverrideBlock::default_for_test()
                },
                OverrideBlock {
                    paths: vec![glob("**/*.md")],
                    extra_dictionaries: Some(vec!["fr".to_string()]),
                    ..OverrideBlock::default_for_test()
                },
            ],
            ..Default::default()
        };

        assert_eq!(settings.all_dictionary_ids(), ["de", "en_us", "es", "fr"]);
    }

    #[test]
    fn test_all_dictionary_ids_includes_implicit_default() {
        let settings = ConfigSettings {
            overrides: vec![OverrideBlock {
                paths: vec![glob("**/*.md")],
                extra_dictionaries: Some(vec!["es".to_string()]),
                ..OverrideBlock::default_for_test()
            }],
            ..Default::default()
        };

        assert_eq!(settings.all_dictionary_ids(), ["en_us", "es"]);
    }

    #[test]
    fn test_merge_preserves_override_order() {
        let mut global = ConfigSettings {
            words: vec!["global".to_string()],
            overrides: vec![OverrideBlock {
                paths: vec![glob("**/*.md")],
                extra_words: Some(vec!["from_global".to_string()]),
                ..OverrideBlock::default_for_test()
            }],
            ..Default::default()
        };

        let project = ConfigSettings {
            words: vec!["project".to_string()],
            overrides: vec![OverrideBlock {
                paths: vec![glob("**/*.md")],
                extra_words: Some(vec!["from_project".to_string()]),
                ..OverrideBlock::default_for_test()
            }],
            ..Default::default()
        };

        global.merge(project);

        // Overrides should be: global first, then project
        assert_eq!(global.overrides.len(), 2);
        assert_eq!(
            global.overrides[0].extra_words,
            Some(vec!["from_global".to_string()])
        );
        assert_eq!(
            global.overrides[1].extra_words,
            Some(vec!["from_project".to_string()])
        );
    }

    #[test]
    fn test_serialization_with_overrides() {
        let config = ConfigSettings {
            words: vec!["base".to_string()],
            ignore_patterns: vec![pat(r"^```.*$")],
            overrides: vec![OverrideBlock {
                paths: vec![glob("**/*.md")],
                extra_words: Some(vec!["markdown".to_string()]),
                ignore_patterns: Some(vec![pat(r"\bhttps?://\S+")]),
                extra_ignore_patterns: Some(vec![pat(r"^\s*//.*")]),
                ..OverrideBlock::default_for_test()
            }],
            ..Default::default()
        };

        let serialized = toml::to_string_pretty(&config).unwrap();
        let deserialized: ConfigSettings = toml::from_str(&serialized).unwrap();

        // ConfigSettings has no PartialEq (Regex doesn't compare); a stable
        // re-serialization proves the round-trip lost nothing.
        assert_eq!(serialized, toml::to_string_pretty(&deserialized).unwrap());

        let ovr = &deserialized.overrides[0];
        assert_eq!(pattern_strings(&deserialized.ignore_patterns), [r"^```.*$"]);
        assert_eq!(
            pattern_strings(ovr.ignore_patterns.as_deref().unwrap()),
            [r"\bhttps?://\S+"]
        );
        assert_eq!(
            pattern_strings(ovr.extra_ignore_patterns.as_deref().unwrap()),
            [r"^\s*//.*"]
        );
    }

    #[test]
    fn test_config_settings_query_methods() {
        let settings = ConfigSettings {
            dictionaries: vec!["en_us".to_string()],
            words: vec!["codebook".to_string()],
            flag_words: vec!["todo".to_string()],
            min_word_length: Some(4),
            ..Default::default()
        };

        assert_eq!(settings.dictionary_ids(), vec!["en_us"]);
        assert!(settings.is_allowed_word("codebook"));
        assert!(settings.is_allowed_word("CODEBOOK")); // case insensitive
        assert!(!settings.is_allowed_word("unknown"));
        assert!(settings.should_flag_word("todo"));
        assert!(settings.should_flag_word("TODO")); // case insensitive
        assert!(!settings.should_flag_word("done"));
        assert_eq!(settings.min_word_length(), 4);
    }

    #[test]
    fn test_dictionary_ids_default() {
        let settings = ConfigSettings::default();
        assert_eq!(settings.dictionary_ids(), vec!["en_us"]);
    }

    impl OverrideBlock {
        /// Helper for tests: creates an OverrideBlock with all fields set to None/empty.
        fn default_for_test() -> Self {
            Self {
                paths: vec![],
                dictionaries: None,
                words: None,
                flag_words: None,
                ignore_patterns: None,
                include_tags: None,
                exclude_tags: None,
                extra_dictionaries: None,
                extra_words: None,
                extra_flag_words: None,
                extra_ignore_patterns: None,
                extra_include_tags: None,
                extra_exclude_tags: None,
            }
        }
    }
}
