//! Settings that describe the tool rather than a provider: what language the
//! interface speaks, whether it keeps itself current, whether a commit it writes
//! is signed as partly its own, and whether a finished turn is closed with the
//! line that says what it cost.
//!
//! They live in one module because they are one kind of thing — a preference with
//! a defensible default, written only when somebody decides otherwise. An absent
//! key is not a missing value here: it is the default, and the default is the
//! answer for the reader who has never opened the file. That is why each is an
//! `Option` on [`crate::AivoraConfig`] with a resolver beside it, and why nothing
//! in this module ever writes a key the caller did not ask for.
//!
//! Every writer here goes through the same document edit the rest of the crate
//! uses, so comments, key order and tables this crate has never heard of survive a
//! change of mind about any of them.

use crate::models::{read_document, write_document};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;
use toml_edit::{Item, Value};

/// The language the interface speaks.
///
/// Two, because two are written. The variants are the words a config file holds
/// (`"en"`, `"vi"`); everything that turns one into a sentence lives beside the
/// surface that draws it, because the same word belongs in different sentences in
/// different places.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// English, the default: an installation that has configured nothing reads
    /// the language most of the people who install software expect.
    #[default]
    En,
    Vi,
}

impl Language {
    /// The word this language is written as, in the config and in `/lang`.
    pub fn as_str(self) -> &'static str {
        match self {
            Language::En => "en",
            Language::Vi => "vi",
        }
    }

    /// The language a word names, or `None` for anything else.
    ///
    /// Case and surrounding space are forgiven because this is typed by hand in a
    /// config file and after a slash command; an unknown word is `None` rather than
    /// the default, so a caller can say "that is not a language" instead of
    /// silently doing nothing.
    pub fn parse(text: &str) -> Option<Language> {
        match text.trim().to_ascii_lowercase().as_str() {
            "en" | "english" => Some(Language::En),
            "vi" | "vietnamese" | "tieng-viet" => Some(Language::Vi),
            _ => None,
        }
    }

    /// Every language, in the order a chooser should offer them.
    pub fn all() -> &'static [Language] {
        &[Language::En, Language::Vi]
    }
}

/// Key of the language setting.
pub const LANGUAGE_KEY: &str = "language";
/// Key of the self-update setting.
pub const AUTO_UPDATE_KEY: &str = "auto_update";
/// Key of the commit co-author setting.
pub const CO_AUTHOR_KEY: &str = "co_author";
/// Key of the setting that closes a finished turn with what it cost.
pub const TURN_LINE_KEY: &str = "turn_line";

/// Write `language` as the config's `language` key.
pub fn set_language(config_path: &Path, language: Language) -> Result<()> {
    set_scalar(config_path, LANGUAGE_KEY, Value::from(language.as_str()))
}

/// Write `auto_update` as the config's `auto_update` key.
pub fn set_auto_update(config_path: &Path, on: bool) -> Result<()> {
    set_scalar(config_path, AUTO_UPDATE_KEY, Value::from(on))
}

/// Write `co_author` as the config's `co_author` key.
pub fn set_co_author(config_path: &Path, on: bool) -> Result<()> {
    set_scalar(config_path, CO_AUTHOR_KEY, Value::from(on))
}

/// Write `turn_line` as the config's `turn_line` key.
pub fn set_turn_line(config_path: &Path, on: bool) -> Result<()> {
    set_scalar(config_path, TURN_LINE_KEY, Value::from(on))
}

/// Put `value` at `key`, keeping everything else in the file exactly as it is.
///
/// The key is written even when it would match the default: a reader who made a
/// choice should be able to see the choice in the file, and a key that explains
/// itself is better than one that has to be inferred from the absence of another.
fn set_scalar(config_path: &Path, key: &str, value: Value) -> Result<()> {
    let mut doc = read_document(config_path)?;
    if let Some(existing) = doc.get(key) {
        // A key that is a table cannot hold a scalar, and replacing it silently
        // would delete whatever the reader put there.
        if !existing.is_value() {
            anyhow::bail!(
                "`{key}` in {} is not a single value, so it cannot be set to one; remove the \
                 table or write it as `{key} = ...`",
                config_path.display()
            );
        }
        // Nothing to do when it already says what was asked for: rewriting the
        // file for a no-op would move its modification time for no reason.
        if existing
            .as_value()
            .is_some_and(|current| current.to_string() == value.to_string())
        {
            return Ok(());
        }
    }
    doc.insert(key, Item::Value(value));
    write_document(config_path, &doc)
}

/// The permission modes a config may name, in the order a chooser offers them.
pub const PERMISSION_MODES: [&str; 5] = ["read-only", "ask", "accept-edits", "full-access", "plan"];

/// Key of the default permission mode, under the `[permissions]` table.
pub const PERMISSION_MODE_KEY: &str = "mode";
/// The table the mode lives in.
pub const PERMISSIONS_TABLE: &str = "permissions";

/// Write `mode` as the config's default permission mode.
///
/// The word is checked here rather than at the next start: a mode the loader
/// refuses would leave a file this application cannot open, and the panel that
/// writes this one is a keystroke away from any of the five. Everything else in
/// the `[permissions]` table — the allow and deny rules — is left exactly as it
/// was, because those are the reader's standing instructions and changing a
/// default is not a reason to lose them.
pub fn set_permission_mode(config_path: &Path, mode: &str) -> Result<()> {
    let mode = mode.trim();
    if !PERMISSION_MODES.contains(&mode) {
        anyhow::bail!(
            "{mode:?} is not a permission mode; write one of: {}",
            PERMISSION_MODES.join(", ")
        );
    }
    let mut doc = read_document(config_path)?;
    let table = doc.get_mut(PERMISSIONS_TABLE);
    match table {
        None => {
            let mut fresh = toml_edit::Table::new();
            fresh.insert(PERMISSION_MODE_KEY, Item::Value(Value::from(mode)));
            doc.insert(PERMISSIONS_TABLE, Item::Table(fresh));
        }
        Some(item) => {
            let Some(table) = item.as_table_mut() else {
                anyhow::bail!(
                    "`{PERMISSIONS_TABLE}` in {} is not a table, so the mode cannot be written \
                     there; write it as `[{PERMISSIONS_TABLE}]` with `{PERMISSION_MODE_KEY} = \
                     \"...\"`",
                    config_path.display()
                );
            };
            table.insert(PERMISSION_MODE_KEY, Item::Value(Value::from(mode)));
        }
    }
    write_document(config_path, &doc)
}
