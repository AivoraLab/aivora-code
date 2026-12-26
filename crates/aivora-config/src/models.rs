//! The data layer behind the "Select Model" panel: which models a config
//! offers, how a typed context window becomes a number, and how one edit is
//! written back into the file the panel read.
//!
//! The writes deliberately do not go through `toml::to_string` on
//! [`AivoraConfig`]. That file belongs to the user and holds comments, an order
//! and keys this crate has never heard of; a serialize-from-struct round trip
//! would drop all three. Every function here opens the document with
//! `toml_edit`, changes the one item it was asked to change, and writes the
//! rest back as it found it.

use crate::{is_api_key_env_name, AivoraConfig, ProviderProfile, MIN_CONTEXT_LIMIT};
use anyhow::{anyhow, Context, Result};
use std::path::Path;
use toml_edit::{Decor, DocumentMut, InlineTable, Item, Key, Table, Value};

/// The id [`AivoraConfig::models`] gives the legacy `[provider]` table: it is
/// the one table whose id is not a key, and `--provider` has to call it
/// something.
pub const DEFAULT_PROFILE_ID: &str = "default";

/// One row of the "Select Model" panel: a profile, reduced to what the panel
/// shows and edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEntry {
    /// The id `--provider` takes: a `[providers.<id>]` key, or
    /// [`DEFAULT_PROFILE_ID`] for the legacy `[provider]` table.
    pub id: String,
    /// The model id the profile sends. Empty means the profile names none and
    /// the endpoint decides.
    pub model: String,
    /// `context_limit`, when the profile states one. `None` means the run sizes
    /// itself from the endpoint, which is what most profiles should do.
    pub context: Option<u32>,
    /// `max_output_tokens`, when the profile states one. `None` means the
    /// endpoint decides how much it may write.
    pub output: Option<u32>,
    /// `reasoning_effort`; `""` is off, and sends no field at all.
    pub thinking: String,
}

impl ModelEntry {
    fn of(id: impl Into<String>, profile: &ProviderProfile) -> Self {
        Self {
            id: id.into(),
            model: profile.model.clone(),
            context: profile.context_limit,
            output: profile.max_output_tokens,
            thinking: profile.reasoning_effort.clone(),
        }
    }
}

impl AivoraConfig {
    /// Every configured model, in the order the panel lists them.
    ///
    /// The legacy `[provider]` table comes first, as [`DEFAULT_PROFILE_ID`],
    /// whenever the file holds it: that table is what a run with no `--provider`
    /// selects — see [`AivoraConfig::profile`] — so a file carrying both shapes
    /// has a running profile which only this row can name. Leaving it out while
    /// `[providers.*]` tables existed made `/model` show every model except the
    /// one answering, and the reader's own model look like a second choice.
    ///
    /// The named tables follow in id order, so two runs of the panel over one file
    /// always list the same rows in the same places. Both the writing layer
    /// ([`set_model`] and the three whole-profile writes) and `--provider` accept
    /// [`DEFAULT_PROFILE_ID`] for the legacy table, so the row is one the panel can
    /// edit as well as draw.
    ///
    /// A file that also holds `[providers.default]` gets no legacy row: that name is
    /// the named table's by the rule every other reader follows — `providers` is
    /// asked first — so a second row carrying it would be a row nothing could
    /// select, with the id printed twice and a model that is not the one an edit of
    /// it would reach.
    pub fn models(&self) -> Vec<ModelEntry> {
        let mut rows: Vec<ModelEntry> = Vec::new();
        let shadowed = self.providers.contains_key(DEFAULT_PROFILE_ID);
        if let Some(profile) = self.provider.as_ref().filter(|_| !shadowed) {
            rows.push(ModelEntry::of(DEFAULT_PROFILE_ID, profile));
        }
        rows.extend(
            self.providers
                .iter()
                .map(|(id, profile)| ModelEntry::of(id.as_str(), profile)),
        );
        rows
    }
}

/// Turn what the user typed into a token count: the one shape both the context
/// window and the output cap are typed in.
///
/// - `""` (or only spaces) is `Ok(None)`: the field was emptied, and that means
///   "the default", not "a count of zero".
/// - A bare number is taken as tokens: `"200000"` is 200000.
/// - A trailing `k` or `m` multiplies by a thousand or by a million:
///   `"128k"` and `"128K"` are 128_000, `"1m"` is 1_000_000. Decimal
///   multipliers, not binary ones: this is the number the user typed and will
///   read back, and 128_000 is what `128k` means everywhere else.
/// - A fraction needs that suffix, because it is the suffix that makes it a
///   whole count: `"1.5m"` is 1_500_000, while `"1.5"` is refused rather than
///   rounded to 1 or to 2 — half a token is not a thing to write into a file.
///   A fraction the multiplier cannot turn into whole tokens (`"1.0005k"`) is
///   refused for the same reason. The point is the decimal separator: a comma is
///   refused, since in one locale it groups thousands and in another it splits a
///   decimal, and a count that changes meaning with the reader's keyboard is
///   worse than one that asks to be typed again.
///
/// Surrounding spaces are ignored, and case never matters. A zero, a word, and a
/// count too large for a `u32` are errors whose message restates what is
/// accepted and repeats what was typed. There is no floor here: what a count is
/// too small *for* is the caller's business, and both callers add their own rule
/// ([`parse_context_window`] has one, [`parse_output_tokens`] has none).
pub fn parse_token_count(text: &str) -> Result<Option<u32>> {
    let text = text.trim();
    token_count(text).map_err(|shape| {
        anyhow!(
            "{text:?} is not a token count: {}. Write the number — 20000 — or a count followed \
             by k or m, meaning a thousand and a million (128k = 128000, 1.5m = 1500000); empty \
             the field to use the default.",
            shape.why()
        )
    })
}

/// Turn what the user typed into a context window override: [`parse_token_count`]
/// plus the floor a window has to clear.
///
/// The floor is the loader's ([`MIN_CONTEXT_LIMIT`]), asked here as well so the
/// panel or the wizard cannot write a config that the next start-up refuses.
pub fn parse_context_window(text: &str) -> Result<Option<u32>> {
    let text = text.trim();
    let window = token_count(text).map_err(|shape| window_shape_error(text, shape.why()))?;
    match window {
        Some(window) if window < MIN_CONTEXT_LIMIT => Err(window_shape_error(
            text,
            &format!("the smallest window a profile may declare is {MIN_CONTEXT_LIMIT} tokens"),
        )),
        _ => Ok(window),
    }
}

/// Turn what the user typed into an output cap: [`parse_token_count`] and nothing
/// else.
///
/// No floor, deliberately: the window's floor exists because compaction cannot
/// work below it, and an answer has no such invariant — 512 tokens is a
/// perfectly good cap for a one-line reply, and a build that refused it would be
/// arguing with a number the endpoint accepts.
pub fn parse_output_tokens(text: &str) -> Result<Option<u32>> {
    let text = text.trim();
    token_count(text).map_err(|shape| {
        anyhow!(
            "{text:?} is not an output token count: {}. Write the number — 8192 — or a count \
             followed by k or m, meaning a thousand and a million (20k = 20000, 1.5m = 1500000); \
             empty the field to let the endpoint decide how much it may write.",
            shape.why()
        )
    })
}

/// Why a typed count is not a count: the shape the text has, which each reader
/// says in its own sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenShape {
    /// Letters, a sign, a comma, a stray space, more than one point.
    NotANumber,
    /// A fraction with no `k` or `m` after it, which names no whole count.
    FractionWithoutSuffix,
    /// A fraction the multiplier cannot turn into whole tokens.
    NotWholeTokens,
    /// More tokens than a `u32` holds.
    TooLarge,
    /// A typed zero, which no request can carry.
    Zero,
}

impl TokenShape {
    /// The clause both readers put after the colon.
    fn why(self) -> &'static str {
        match self {
            TokenShape::NotANumber => "it is not a number: digits, and a point for a fraction",
            TokenShape::FractionWithoutSuffix => "a fraction of a token needs k or m after it",
            TokenShape::NotWholeTokens => "that fraction of a token is not a whole token",
            TokenShape::TooLarge => "it is more tokens than a 32-bit count can hold",
            TokenShape::Zero => "0 tokens is not a count",
        }
    }
}

/// [`parse_token_count`] without the sentence: `text` is already trimmed, and
/// the caller turns a shape into its own words.
fn token_count(text: &str) -> Result<Option<u32>, TokenShape> {
    if text.is_empty() {
        return Ok(None);
    }
    // The last byte is ASCII in both branches, so slicing it off is on a char
    // boundary whatever the digits before it are.
    let (digits, multiplier) = match text.as_bytes().last() {
        Some(b'k' | b'K') => (&text[..text.len() - 1], 1_000u128),
        Some(b'm' | b'M') => (&text[..text.len() - 1], 1_000_000u128),
        _ => (text, 1u128),
    };
    // `128 k` is the same count as `128k`: the space belongs to the number.
    let digits = digits.trim_end();
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits, None),
    };
    if whole.is_empty() || !whole.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(TokenShape::NotANumber);
    }
    let whole: u128 = match whole.parse::<u64>() {
        Ok(whole) => u128::from(whole),
        // Digits that do not fit a `u64` are not a bad shape: they are a count
        // too large, and the message has to say so rather than call them a word.
        Err(_) => return Err(TokenShape::TooLarge),
    };
    let mut count = whole * multiplier;
    if let Some(fraction) = fraction {
        if multiplier == 1 {
            return Err(TokenShape::FractionWithoutSuffix);
        }
        if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(TokenShape::NotANumber);
        }
        // The fraction as an integer over its own power of ten, kept exact: a
        // float would round `1.0005k` into 1000.5 and quietly pick one side.
        let scale = 10u128
            .checked_pow(u32::try_from(fraction.len()).unwrap_or(u32::MAX))
            .ok_or(TokenShape::NotWholeTokens)?;
        let numerator = fraction
            .parse::<u128>()
            .ok()
            .and_then(|fraction| fraction.checked_mul(multiplier))
            .ok_or(TokenShape::NotWholeTokens)?;
        if numerator % scale != 0 {
            return Err(TokenShape::NotWholeTokens);
        }
        count += numerator / scale;
    }
    let Some(count) = u32::try_from(count).ok() else {
        return Err(TokenShape::TooLarge);
    };
    if count == 0 {
        return Err(TokenShape::Zero);
    }
    Ok(Some(count))
}

/// The one refusal for a typed context window. It says what shape was wanted
/// and what was found, so the panel can print it as it is.
fn window_shape_error(text: &str, why: &str) -> anyhow::Error {
    anyhow!(
        "{text:?} is not a context window: {why}. Write a token count — 200000 — or a count \
         followed by k or m, meaning a thousand and a million (128k = 128000, 1m = 1000000); \
         empty the field to drop the override and let the run size itself from the endpoint."
    )
}

/// Set profile `id`'s model (`""` clears it).
pub fn set_model(config_path: &Path, id: &str, model: &str) -> Result<()> {
    let model = model.trim();
    edit_profile(config_path, id, |profile| {
        profile.set("model", Value::from(model));
    })
}

/// Set profile `id`'s `context_limit`, or remove the key with `None` so the run
/// sizes itself from the endpoint again.
pub fn set_context_window(config_path: &Path, id: &str, window: Option<u32>) -> Result<()> {
    if let Some(window) = window {
        if window < MIN_CONTEXT_LIMIT {
            anyhow::bail!(
                "{window} is too small a context window for profile {id:?}: use at least \
                 {MIN_CONTEXT_LIMIT} tokens, or None to remove the override and let the run \
                 size itself from the endpoint"
            );
        }
    }
    edit_profile(config_path, id, |profile| match window {
        Some(window) => profile.set("context_limit", Value::from(i64::from(window))),
        None => profile.remove("context_limit"),
    })
}

/// Set profile `id`'s `max_output_tokens`, or remove the key with `None` so the
/// endpoint decides how much it may write.
///
/// A zero is refused here rather than written: it is the one count no request can
/// carry, and refusing it at the keystroke keeps it out of the file instead of
/// leaving the endpoint to say so on the next turn. There is no floor beside
/// that — a short cap is a real setting, and the window's 4096 does not apply to
/// an answer.
pub fn set_max_output_tokens(config_path: &Path, id: &str, tokens: Option<u32>) -> Result<()> {
    if tokens == Some(0) {
        anyhow::bail!(
            "profile {id:?} cannot be written with a max_output_tokens of 0: write a positive \
             count, or None to remove the key and let the endpoint decide how much it may write"
        );
    }
    edit_profile(config_path, id, |profile| match tokens {
        Some(tokens) => profile.set("max_output_tokens", Value::from(i64::from(tokens))),
        None => profile.remove("max_output_tokens"),
    })
}

/// Set profile `id`'s `reasoning_effort`; `""` removes the key, which is how a
/// profile says "send no thinking field" — an endpoint that reasons on request
/// then returns no reasoning at all.
///
/// The value is stored as given (trimmed): the words an endpoint accepts are
/// the endpoint's business, and refusing `minimal` here because this crate only
/// knows `low`/`medium`/`high` would close a door the provider layer keeps open.
pub fn set_reasoning_effort(config_path: &Path, id: &str, effort: &str) -> Result<()> {
    let effort = effort.trim();
    edit_profile(config_path, id, |profile| {
        if effort.is_empty() {
            profile.remove("reasoning_effort");
        } else {
            profile.set("reasoning_effort", Value::from(effort));
        }
    })
}

/// Add profile `id` as a `[providers.<id>]` table holding `profile`.
///
/// An id already in the file is an error rather than an overwrite: the panel's
/// "new profile" field is filled in by hand, and silently replacing a profile
/// with the same name would lose whatever was in it. The file is created when
/// it does not exist yet, and nothing else in it is touched.
///
/// An `api_key_env` that cannot name an environment variable is refused before
/// anything is written: the loader refuses that value, so writing it would produce
/// a file no run can read — every profile in it lost to one field.
pub fn add_profile(config_path: &Path, id: &str, profile: &ProviderProfile) -> Result<()> {
    let id = checked_profile_id(id)?;
    check_profile_window(id, profile)?;
    check_profile_output_tokens(id, profile)?;
    check_profile_api_key_env(id, profile)?;

    let mut doc = read_document(config_path)?;
    let known = known_profile_ids(&doc);
    if profile_shape(&doc, id).is_some() {
        anyhow::bail!(
            "profile {id:?} already exists in {} (known: {known}); edit it instead of adding a \
             second profile with the same id",
            config_path.display()
        );
    }

    let item = Item::Table(profile_table_of(profile));
    insert_profile(config_path, &mut doc, id, &Key::new(id), item)?;
    write_document(config_path, &doc)
}

/// Rewrite profile `id` as `profile`: every field this crate understands, in the
/// table that already holds the profile.
///
/// The table is edited where it stands rather than rebuilt from the struct, so
/// its place in the file, the comments on the lines that survive, the keys this
/// crate has never heard of and every other table stay as the user wrote them.
/// A field the profile leaves empty loses its key, except `base_url` and
/// `api_key_env`: those two are always written, because an omitted `base_url`
/// makes the file unreadable and an omitted `api_key_env` is not the same
/// statement as an empty one ([`profile_table_of`] carries the reasoning).
///
/// `profile.id` names the profile afterwards. When it is an id other than `id`
/// the table is renamed to `[providers.<new>]` — the fields, their comments and
/// the table's place in the file go with it — and the old name is gone rather
/// than left behind as a stale duplicate. An id the file already uses is
/// refused: a rename that merged two profiles would silently lose one. Naming
/// [`DEFAULT_PROFILE_ID`] writes into the legacy `[provider]` table, which is
/// what that id means everywhere else in this module.
///
/// An `api_key_env` the loader would refuse is refused here too, for the reason
/// [`add_profile`] gives: the write must not be the thing that breaks the file.
pub fn update_profile(config_path: &Path, id: &str, profile: &ProviderProfile) -> Result<()> {
    let id = checked_profile_id(id)?;
    check_profile_window(id, profile)?;
    check_profile_output_tokens(id, profile)?;
    check_profile_api_key_env(id, profile)?;

    let mut doc = read_document(config_path)?;
    let known = known_profile_ids(&doc);
    if profile_shape(&doc, id).is_none() {
        return Err(unknown_profile(config_path, id, &known));
    }
    let renamed_to = renamed_id(id, profile);
    if let Some(new_id) = renamed_to {
        if profile_shape(&doc, new_id).is_some() {
            anyhow::bail!(
                "cannot rename profile {id:?} to {new_id:?} in {}: that id is already a profile \
                 (known: {known}). Pick an id the file does not use, or remove the other profile \
                 first",
                config_path.display()
            );
        }
    }

    match renamed_to {
        Some(new_id) => rename_profile(config_path, &mut doc, id, new_id, profile)?,
        None => {
            // The profile was found above; asking again is what hands out the
            // borrow, since the check itself only borrowed the document for a
            // look.
            let mut table = profile_table(&mut doc, id).expect("the profile exists");
            overwrite_profile(&mut table, profile);
        }
    }
    write_document(config_path, &doc)
}

/// Delete profile `id`, and nothing else.
///
/// A named profile's `[providers.<id>]` table goes, or the legacy `[provider]`
/// when `id` is [`DEFAULT_PROFILE_ID`]. The last named profile takes the
/// `providers` table with it, so deleting it does not leave a header with
/// nothing under it. An id the file does not hold is an error, not a quiet
/// success: a panel that reported "removed" would otherwise be describing a
/// profile that was never there.
pub fn remove_profile(config_path: &Path, id: &str) -> Result<()> {
    let id = checked_profile_id(id)?;

    let mut doc = read_document(config_path)?;
    let known = known_profile_ids(&doc);
    let removed = take_profile(&mut doc, id).map(|(shape, _item, _key)| shape);
    match removed {
        None => return Err(unknown_profile(config_path, id, &known)),
        Some(ProfileShape::Named) => drop_empty_providers(&mut doc),
        Some(ProfileShape::Legacy) => {}
    }
    write_document(config_path, &doc)
}

/// The table [`add_profile`] writes for one profile: every key that carries
/// meaning, and no key that only restates a default.
///
/// `base_url` and `api_key_env` are always written — an empty `api_key_env` is
/// a statement ("this endpoint needs no key") that an omitted key would turn
/// into the opposite ("read `AIVORA_API_KEY`"). Everything else appears only
/// when the profile has something to say.
fn profile_table_of(profile: &ProviderProfile) -> Table {
    let mut table = Table::new();
    table.insert(
        "base_url",
        Item::Value(Value::from(profile.base_url.as_str())),
    );
    table.insert(
        "api_key_env",
        Item::Value(Value::from(profile.api_key_env.as_str())),
    );
    if !profile.api_key.is_empty() {
        table.insert(
            "api_key",
            Item::Value(Value::from(profile.api_key.as_str())),
        );
    }
    if !profile.model.is_empty() {
        table.insert("model", Item::Value(Value::from(profile.model.as_str())));
    }
    if let Some(window) = profile.context_limit {
        table.insert("context_limit", Item::Value(Value::from(i64::from(window))));
    }
    if let Some(tokens) = profile.max_output_tokens {
        table.insert(
            "max_output_tokens",
            Item::Value(Value::from(i64::from(tokens))),
        );
    }
    if !profile.referer.is_empty() {
        table.insert(
            "referer",
            Item::Value(Value::from(profile.referer.as_str())),
        );
    }
    if !profile.title.is_empty() {
        table.insert("title", Item::Value(Value::from(profile.title.as_str())));
    }
    if !profile.reasoning_effort.is_empty() {
        table.insert(
            "reasoning_effort",
            Item::Value(Value::from(profile.reasoning_effort.as_str())),
        );
    }
    table
}

/// The id `profile` asks to be saved under, when that is not `id` already.
fn renamed_id<'a>(id: &str, profile: &'a ProviderProfile) -> Option<&'a str> {
    let wanted = profile.id.trim();
    (!wanted.is_empty() && wanted != id).then_some(wanted)
}

/// The keys `[providers.<id>]` may hold. Anything else in a profile's table is a
/// key this crate has never heard of, and stays where the user put it.
const PROFILE_KEYS: [&str; 9] = [
    "base_url",
    "api_key_env",
    "api_key",
    "model",
    "context_limit",
    "max_output_tokens",
    "referer",
    "title",
    "reasoning_effort",
];

/// Write `profile`'s fields into `table`: the keys that carry a value are set,
/// the keys the profile leaves empty are removed, and the comment on a line that
/// survives stays on it.
///
/// The wanted table is the same one [`add_profile`] writes, so a profile added
/// and then edited reads back identically — one shape of profile in this crate,
/// not two.
fn overwrite_profile(table: &mut ProfileTable<'_>, profile: &ProviderProfile) {
    let wanted = profile_table_of(profile);
    for key in PROFILE_KEYS {
        match wanted.get(key) {
            Some(Item::Value(value)) => table.set(key, value.clone()),
            _ => table.remove(key),
        }
    }
}

/// Insert `item` as profile `key` under the file's `providers` table, in
/// whichever of the two shapes the file already uses.
fn insert_profile(
    config_path: &Path,
    doc: &mut DocumentMut,
    id: &str,
    key: &Key,
    item: Item,
) -> Result<()> {
    let providers = doc.as_table_mut().entry("providers").or_insert_with(|| {
        // Implicit, so the new profile does not leave an empty `[providers]`
        // header behind that the user never wrote.
        let mut providers = Table::new();
        providers.set_implicit(true);
        Item::Table(providers)
    });
    match providers {
        Item::Table(providers) => {
            providers.insert_formatted(key, item);
            Ok(())
        }
        Item::Value(Value::InlineTable(providers)) => {
            // The file spells `providers` inline; keep it that way rather than
            // turning a one-line table into a whole section.
            let inline = match item {
                Item::Table(table) => inline_table_of(table),
                Item::Value(Value::InlineTable(inline)) => inline,
                _ => anyhow::bail!(
                    "`providers.{id}` in {} is not a table, so a profile cannot be written there",
                    config_path.display()
                ),
            };
            providers.insert_formatted(key, Value::InlineTable(inline));
            Ok(())
        }
        _ => anyhow::bail!(
            "`providers` in {} is not a table, so a profile cannot be written to it",
            config_path.display()
        ),
    }
}

fn inline_table_of(table: Table) -> InlineTable {
    let mut inline = InlineTable::new();
    for (key, item) in table.iter() {
        if let Some(value) = item.as_value() {
            inline.insert(key, value.clone());
        }
    }
    inline
}

/// Which of the file's two shapes a profile is stored in: a keyed
/// `[providers.<id>]` table, or the unkeyed legacy `[provider]`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileShape {
    Named,
    Legacy,
}

/// The shape profile `id` is stored in, if the document holds it at all.
///
/// Read-only, so a caller can ask twice — once to decide, once to mutate —
/// without holding a borrow across the decision.
fn profile_shape(doc: &DocumentMut, id: &str) -> Option<ProfileShape> {
    let named = doc
        .as_table()
        .get("providers")
        .and_then(|providers| providers.as_table_like())
        .and_then(|providers| providers.get(id))
        .is_some_and(|item| item.as_table_like().is_some());
    if named {
        return Some(ProfileShape::Named);
    }
    (id == DEFAULT_PROFILE_ID && doc.as_table().get("provider").is_some())
        .then_some(ProfileShape::Legacy)
}

/// Remove profile `id`'s table from `doc` and hand it back whole, with the key it
/// was stored under — a key's decor is where a comment written above the header
/// lives, and it belongs to the profile rather than to the name it had.
fn take_profile(doc: &mut DocumentMut, id: &str) -> Option<(ProfileShape, Item, Key)> {
    match profile_shape(doc, id)? {
        ProfileShape::Named => {
            let providers = doc.as_table_mut().get_mut("providers")?;
            match providers {
                Item::Table(providers) => {
                    let (key, item) = providers.remove_entry(id)?;
                    Some((ProfileShape::Named, item, key))
                }
                Item::Value(Value::InlineTable(providers)) => {
                    let value = providers.remove(id)?;
                    // An inline profile shares one line with its siblings, so
                    // there is no decor of its own to carry.
                    Some((ProfileShape::Named, Item::Value(value), Key::new(id)))
                }
                _ => None,
            }
        }
        ProfileShape::Legacy => Some((
            ProfileShape::Legacy,
            doc.as_table_mut().remove("provider")?,
            Key::new("provider"),
        )),
    }
}

/// Move profile `id`'s table to `new_id`, with `profile`'s fields in it.
fn rename_profile(
    config_path: &Path,
    doc: &mut DocumentMut,
    id: &str,
    new_id: &str,
    profile: &ProviderProfile,
) -> Result<()> {
    let (_shape, mut item, key) = take_profile(doc, id).expect("the profile exists");
    if let Some(mut table) = as_profile_table(&mut item) {
        overwrite_profile(&mut table, profile);
    }
    let mut renamed = Key::new(new_id);
    *renamed.leaf_decor_mut() = key.leaf_decor().clone();
    if new_id == DEFAULT_PROFILE_ID {
        // That id is the legacy table's name, so a profile moved onto it becomes
        // `[provider]` rather than a `[providers.default]` that would read as
        // the same id twice — and shadow the legacy table for good.
        let mut legacy = Key::new("provider");
        *legacy.leaf_decor_mut() = key.leaf_decor().clone();
        doc.as_table_mut().insert_formatted(&legacy, item);
        drop_empty_providers(doc);
        return Ok(());
    }
    insert_profile(config_path, doc, new_id, &renamed, item)
}

/// Remove a `providers` table that no longer holds a profile, so deleting the
/// last one does not leave a header with nothing under it.
fn drop_empty_providers(doc: &mut DocumentMut) {
    let empty = doc
        .as_table()
        .get("providers")
        .is_some_and(|providers| match providers {
            Item::Table(table) => table.is_empty(),
            Item::Value(Value::InlineTable(table)) => table.is_empty(),
            _ => false,
        });
    if empty {
        doc.as_table_mut().remove("providers");
    }
}

/// A profile's id, trimmed. It is the name `--provider <id>` selects, so an
/// empty one would name nothing.
fn checked_profile_id(id: &str) -> Result<&str> {
    let id = id.trim();
    if id.is_empty() {
        anyhow::bail!("a profile needs an id: it is the name `--provider <id>` selects");
    }
    Ok(id)
}

/// Refuse a window the loader would refuse anyway, before the file is written.
fn check_profile_window(id: &str, profile: &ProviderProfile) -> Result<()> {
    match profile.context_limit {
        Some(window) if window < MIN_CONTEXT_LIMIT => anyhow::bail!(
            "profile {id:?} declares a context window of {window}, which is too small: use at \
             least {MIN_CONTEXT_LIMIT} tokens, or leave the window unset to let the run size \
             itself from the endpoint"
        ),
        _ => Ok(()),
    }
}

/// Refuse an output cap no request can carry, before the file is written.
///
/// Only a zero: unlike the window, an answer has no floor compaction depends on,
/// so there is no second number to check here. The check exists at all because a
/// profile built in code can hold what no keystroke would have typed — see
/// [`set_max_output_tokens`], whose refusal this repeats for the whole-profile
/// writers.
fn check_profile_output_tokens(id: &str, profile: &ProviderProfile) -> Result<()> {
    match profile.max_output_tokens {
        Some(0) => anyhow::bail!(
            "profile {id:?} declares max_output_tokens = 0, which no request can carry: write a \
             positive count, or leave the key out to let the endpoint decide how much it may write"
        ),
        _ => Ok(()),
    }
}

/// Refuse an `api_key_env` the loader would refuse anyway, before the file is
/// written.
///
/// The field names the environment variable a key is read from, and a value that
/// cannot be such a name — a key somebody pasted into the wrong field, most
/// often — makes the whole config unreadable at the next start-up: the loader
/// refuses it, and every profile in the file goes with it. So the rule is asked
/// here, on the way out, which guards every writer at once — the panel's form, the
/// first-run wizard, and anything that calls this crate directly. An empty value
/// is legal and means "this endpoint needs no key".
///
/// The refusal names the field and the profile and never repeats the value: a
/// pasted key is a secret, and this is the second place it would be written.
fn check_profile_api_key_env(id: &str, profile: &ProviderProfile) -> Result<()> {
    if is_api_key_env_name(&profile.api_key_env) {
        return Ok(());
    }
    Err(anyhow!(
        "profile {id:?} cannot be written with the api_key_env it carries: that field names the \
         environment variable the key is read from — letters, digits and underscores, not starting \
         with a digit, or empty for an endpoint that needs no key — and the value there cannot be \
         such a name, so a config written with it could not be read back. Put the key in \
         `api_key` instead; the value is not repeated here because a pasted key is a secret."
    ))
}

/// One profile's table, in whichever of the two shapes the user wrote it: a
/// `[header]` section, or an inline `{ ... }` table. Both are legal TOML and
/// `toml` reads both, so a panel that can read a file must be able to write it
/// back, not turn part of it into a dead end.
enum ProfileTable<'a> {
    Header(&'a mut Table),
    Inline(&'a mut InlineTable),
}

impl ProfileTable<'_> {
    /// The decor already on `key`'s value: the spacing and the trailing comment
    /// of the line a rewrite replaces, which a fresh `Value` would drop.
    fn decor(&self, key: &str) -> Option<Decor> {
        match self {
            ProfileTable::Header(table) => table.get(key)?.as_value().map(|v| v.decor().clone()),
            ProfileTable::Inline(table) => table.get(key).map(|v| v.decor().clone()),
        }
    }

    fn set(&mut self, key: &str, mut value: Value) {
        if let Some(decor) = self.decor(key) {
            *value.decor_mut() = decor;
        }
        match self {
            ProfileTable::Header(table) => {
                table.insert(key, Item::Value(value));
            }
            ProfileTable::Inline(table) => {
                table.insert(key, value);
            }
        }
    }

    fn remove(&mut self, key: &str) {
        match self {
            ProfileTable::Header(table) => {
                let _ = table.remove(key);
            }
            ProfileTable::Inline(table) => {
                let _ = table.remove(key);
            }
        }
    }
}

/// Read `config_path`, hand profile `id`'s table to `edit`, write it back.
///
/// This is the whole write path: one read, one edit of one item, one write. No
/// function rewrites the document from a struct.
fn edit_profile<F>(config_path: &Path, id: &str, edit: F) -> Result<()>
where
    F: FnOnce(&mut ProfileTable<'_>),
{
    let mut doc = read_document(config_path)?;
    let known = known_profile_ids(&doc);
    if let Some(mut profile) = profile_table(&mut doc, id) {
        edit(&mut profile);
        return write_document(config_path, &doc);
    }
    Err(unknown_profile(config_path, id, &known))
}

/// Profile `id`'s table, if the document has one: a `[providers.<id>]` first,
/// then, for [`DEFAULT_PROFILE_ID`], the legacy `[provider]`.
fn profile_table<'a>(doc: &'a mut DocumentMut, id: &str) -> Option<ProfileTable<'a>> {
    // Which branch to take is decided from a read-only look first: asking
    // `[providers]` and then `[provider]` through `&mut` in one function makes
    // the two borrows overlap.
    match profile_shape(doc, id)? {
        ProfileShape::Named => {
            let providers = doc.as_table_mut().get_mut("providers")?;
            child_table(providers, id)
        }
        ProfileShape::Legacy => as_profile_table(doc.as_table_mut().get_mut("provider")?),
    }
}

fn as_profile_table(item: &mut Item) -> Option<ProfileTable<'_>> {
    match item {
        Item::Table(table) => Some(ProfileTable::Header(table)),
        Item::Value(Value::InlineTable(table)) => Some(ProfileTable::Inline(table)),
        _ => None,
    }
}

fn child_table<'a>(parent: &'a mut Item, key: &str) -> Option<ProfileTable<'a>> {
    match parent {
        Item::Table(table) => as_profile_table(table.get_mut(key)?),
        Item::Value(Value::InlineTable(table)) => match table.get_mut(key)? {
            Value::InlineTable(child) => Some(ProfileTable::Inline(child)),
            _ => None,
        },
        _ => None,
    }
}

/// The ids a "no such profile" message can name, so the user sees what the file
/// does hold instead of just what it does not.
fn known_profile_ids(doc: &DocumentMut) -> String {
    let mut ids: Vec<String> = Vec::new();
    if let Some(providers) = doc
        .as_table()
        .get("providers")
        .and_then(|item| item.as_table_like())
    {
        ids.extend(
            providers
                .iter()
                .filter(|(_, item)| item.as_table_like().is_some())
                .map(|(id, _)| id.to_string()),
        );
    }
    if doc.as_table().get("provider").is_some() {
        ids.push(DEFAULT_PROFILE_ID.to_string());
    }
    if ids.is_empty() {
        "none configured".to_string()
    } else {
        ids.join(", ")
    }
}

fn unknown_profile(config_path: &Path, id: &str, known: &str) -> anyhow::Error {
    anyhow!(
        "no provider profile {id:?} in {} (known: {known}); a profile is added with \
         `aivora`'s new-profile entry, which writes a [providers.<id>] table",
        config_path.display()
    )
}

/// The document at `config_path`, or an empty one when the file does not exist.
///
/// Only [`add_profile`] can reach the missing case; the editing functions report
/// an unknown profile, which is the honest answer for a file that is not there.
/// The skills edit reaches it too — a config that holds no `disabled_skills` key
/// is a config that names no switched-off skill — and creates the file only when
/// it has something to write, which is why it is shared rather than copied.
pub(crate) fn read_document(config_path: &Path) -> Result<DocumentMut> {
    match std::fs::read_to_string(config_path) {
        Ok(text) => text
            .parse::<DocumentMut>()
            .with_context(|| format!("parse config {} for editing", config_path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(err) => Err(err).with_context(|| format!("read config {}", config_path.display())),
    }
}

/// Write `doc` to `config_path`, atomically.
///
/// Every in-place edit of the config goes through here, the skills panel's
/// included: one temporary sibling plus one rename, whatever was changed.
///
/// The file is the user's, and a run that is killed halfway through a write
/// would leave a config that no longer parses — the next start-up would then
/// fail over a key the reader never touched. So the text goes to a temporary
/// file beside it and is renamed over the target: `rename` replaces the
/// destination on both Windows and Linux, so a reader sees either the whole old
/// file or the whole new one, and a crash leaves the old one standing. The
/// temporary file is removed if the rename is what failed.
///
/// Two things about the destination are worth spelling out, because the obvious
/// version of this function gets both of them wrong, and both of them are
/// silent when it does.
///
/// The write lands on the file `config_path` names, not on `config_path`
/// itself. A config that is a symlink is a config the reader keeps somewhere
/// else — in a dotfiles repository, say — and the link is what keeps the two
/// directories describing one file. A rename onto the link would replace the
/// link with a regular file: the repository would then be holding a stale copy,
/// and the file the link named would never see the edit at all. So the chain of
/// links is resolved first, and the temporary file is made in the directory of
/// the file at the end of it. The link itself is never opened for writing.
///
/// On Unix the replacement also arrives with the mode of the file it replaces.
/// A fresh file from [`std::fs::write`] is `0o666 & ~umask`, which is `0o644` in
/// practice, and a config holds an endpoint and the name of the variable its key
/// lives in — a reader who narrowed that to `0o600` for that reason would find it
/// world-readable again after one panel write. There is no mode to keep on the
/// platforms that have none, so nothing is done there.
pub(crate) fn write_document(config_path: &Path, doc: &DocumentMut) -> Result<()> {
    // Where the text belongs: `config_path` unless it is a link to somewhere
    // else. Everything below — the directory created, the temporary file, the
    // rename — is about that file, so the link keeps pointing at a file that
    // still holds the truth.
    let target = write_target(config_path);
    if let Some(parent) = target.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create config directory {}", parent.display()))?;
    }
    let temp = temp_path(&target);
    std::fs::write(&temp, doc.to_string())
        .with_context(|| format!("write config {}", temp.display()))?;
    // Before the rename, while the config is still standing and its mode can
    // still be read. After it, the widened mode would have been the file's own
    // for as long as the call took.
    if let Err(err) = copy_mode(&target, &temp) {
        // A temporary file nobody will rename is not the config, and for the
        // reason the failed rename below gives: leaving it behind would hide
        // the failure from the next attempt.
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    std::fs::rename(&temp, &target)
        .inspect_err(|_| {
            // A half-written temporary file is not the config, but leaving it
            // behind would hide the failure from the next attempt.
            let _ = std::fs::remove_file(&temp);
        })
        .with_context(|| format!("replace config {}", config_path.display()))?;
    Ok(())
}

/// The file a write belongs to: `config_path` itself, or the file at the end of
/// the chain of links `config_path` is.
///
/// Resolving the chain is what keeps a symlinked config alive: the rename at the
/// end of [`write_document`] replaces whatever path it is given, and the path a
/// link is, is the link. `canonicalize` follows the links rather than replacing
/// them, and it follows a link to a link the same way, so it answers for the
/// whole chain at once.
///
/// It also fails when the file is not there, which is the case of a config being
/// written for the first time — `add_profile` creates one, and the panel's first
/// write of a fresh install does too. There is no link to resolve in that case,
/// and the name itself is the target: the write goes where the name points, which
/// is what it has always done and what the reader expects of a name they can then
/// open. The same fallback covers a link to a missing file, where the rename
/// replaces the broken link with the file it was meant to name — the reader asked
/// for a config at this path, and an edit that left no config there at all would
/// be the worse answer.
fn write_target(config_path: &Path) -> std::path::PathBuf {
    std::fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf())
}

/// Put the mode of the config being replaced on the file that will replace it.
///
/// This is the Unix half of "the edit changes the text and nothing else": the
/// permissions a reader set are part of the file they set them on, and a write
/// that reset them to whatever the umask allows would be undoing a decision the
/// panel was never asked about. A config that is not there yet gets `0o600`
/// rather than the umask's `0o644`, since a file whose job is to record where the
/// API key lives should not start out readable by every user on the machine.
#[cfg(unix)]
fn copy_mode(target: &Path, temp: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mode = match std::fs::metadata(target) {
        // The twelve permission bits, and only those: the rest of a `st_mode`
        // describes what kind of thing the file is, which `from_mode` has no
        // business setting on a temporary file.
        Ok(meta) => meta.permissions().mode() & 0o777,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0o600,
        // A mode that cannot be read is not a mode this can keep. Guessing one
        // would either widen the config or lock the reader out of it, and both
        // are worth a failed write instead.
        Err(err) => {
            return Err(err).with_context(|| format!("read mode of config {}", target.display()))
        }
    };
    std::fs::set_permissions(temp, std::fs::Permissions::from_mode(mode))
        .with_context(|| format!("set mode {mode:o} on {}", temp.display()))
}

/// Nothing to carry over on a platform whose files do not have a mode: the
/// temporary file keeps what the filesystem gave it, and the rename is the whole
/// of the write. Declared rather than `#[cfg]`-ed out at the call site so the
/// body of [`write_document`] reads the same everywhere.
#[cfg(not(unix))]
fn copy_mode(_target: &Path, _temp: &Path) -> Result<()> {
    Ok(())
}

/// The file a write goes through before it is the config: a sibling, so the
/// rename stays on one filesystem — a rename across mount points is a copy, and
/// a copy is what this is trying to avoid. The process id keeps two runs of the
/// panel from sharing one temporary file.
fn temp_path(config_path: &Path) -> std::path::PathBuf {
    let mut name = config_path.file_name().map_or_else(
        || std::ffi::OsString::from("aivora.toml"),
        |name| name.to_os_string(),
    );
    name.push(format!(".{}.tmp", std::process::id()));
    config_path.with_file_name(name)
}
