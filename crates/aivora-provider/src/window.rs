//! Which context window a run is sized against.
//!
//! Four answers, in this order, and each one is a fact the caller has instead of
//! a guess:
//!
//! 1. **What the user said.** A flag, an environment variable or a config key.
//!    It wins over everything below, including the endpoint's own listing: the
//!    person running the session may be pointing Aivora at a proxy that reports
//!    the model's full window while truncating at a smaller one, and no metadata
//!    knows that better than they do.
//! 2. **What the endpoint reports.** `GET {base_url}/models` is the only source
//!    that knows about the model actually served — a fine-tune, an alias, a
//!    private deployment — so it outranks any table shipped in this binary.
//!    [`model_context_window`] reads it; the caller passes the answer in.
//! 3. **What this build knows.** [`known_context_window`], a short table of the
//!    models Aivora actually meets. Empty windows and unknown models fall
//!    through.
//! 4. **A default, said out loud.** [`ASSUMED_CONTEXT_WINDOW`], and the caller
//!    is expected to tell the user it was assumed: a number chosen by nobody is
//!    the one thing here that must never look like a fact.
//!
//! The result is a window *and* where it came from, because the notice a surface
//! prints is different for "you said 64000" and "I assumed 128000", and a bare
//! number cannot tell them apart.

/// The window assumed when nothing else says otherwise: 128000 tokens.
///
/// Chosen to be the smallest round number that is right for most models met
/// today (128k is the common window; 200k and 1M models are larger, and a
/// smaller guess would compact a conversation that still fits). Being wrong in
/// this direction costs nothing a compaction would not also cost; being wrong
/// the other way throws away context the model could have used.
pub const ASSUMED_CONTEXT_WINDOW: u32 = 128_000;

/// Where the window a run uses came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSource {
    /// The user set it: flag, environment variable or config key.
    User,
    /// The endpoint's `/models` listing reported it for this model.
    Metadata,
    /// The built-in table knew the model.
    Table,
    /// Nothing knew it, and [`ASSUMED_CONTEXT_WINDOW`] was used.
    Assumed,
}

impl WindowSource {
    /// The word a notice uses for this source.
    pub fn as_str(&self) -> &'static str {
        match self {
            WindowSource::User => "set by the user",
            WindowSource::Metadata => "reported by the endpoint",
            WindowSource::Table => "known for this model",
            WindowSource::Assumed => "assumed",
        }
    }

    /// Whether the user has to be told where the number came from.
    ///
    /// Only an assumption is worth an unprompted warning: a value the user set
    /// is theirs, and the other two are facts about the endpoint. A warning on
    /// every start is a warning nobody reads.
    pub fn needs_warning(&self) -> bool {
        matches!(self, WindowSource::Assumed)
    }
}

/// The window for `model`, and where it came from.
///
/// `user` is whatever the user set, `reported` whatever the endpoint's listing
/// said. Both are `Option` because "not set" and "set to something" are
/// different, and a window of zero is not a window either way.
pub fn resolve_context_window(
    model: &str,
    user: Option<u32>,
    reported: Option<u32>,
) -> (u32, WindowSource) {
    if let Some(window) = user.filter(|window| *window > 0) {
        return (window, WindowSource::User);
    }
    if let Some(window) = reported.filter(|window| *window > 0) {
        return (window, WindowSource::Metadata);
    }
    if let Some(window) = known_context_window(model) {
        return (window, WindowSource::Table);
    }
    (ASSUMED_CONTEXT_WINDOW, WindowSource::Assumed)
}

/// The one line a run prints when the window was not known.
///
/// It names the model, every source that was tried, and the number used, so the
/// reader can either accept it or set one of the three that would have won.
pub fn assumed_window_warning(model: &str, window: u32) -> String {
    format!(
        "warning: context window for model {model:?} is unknown (no --context-window, \
         no window reported by the endpoint's /models listing, and not a known model); \
         assuming {window} tokens — set --context-window, AIVORA_CONTEXT_WINDOW or \
         context_window in the config to override"
    )
}

/// Windows this build knows for models Aivora meets, most specific key first.
///
/// Order matters: the first key that appears in the lowercased model id wins, so
/// `gpt-4.1` is listed before `gpt-4` and `deepseek-reasoner` before
/// `deepseek`. Keys are substrings rather than whole ids because a served id
/// usually carries a date or a version suffix (`gpt-4o-2024-11-20`,
/// `claude-sonnet-4-5`) and those do not change the window.
///
/// This table is the weakest tier above "assume": it cannot know about a
/// fine-tune or a proxy's truncation, which is why the endpoint's own listing
/// outranks it and a user value outranks both.
const KNOWN_WINDOWS: &[(&str, u32)] = &[
    // OpenAI. 1,047,576 is the model's documented window, not a round number.
    ("gpt-4.1", 1_047_576),
    ("gpt-4o", 128_000),
    ("gpt-4-turbo", 128_000),
    ("gpt-4", 8_192),
    ("gpt-3.5", 16_385),
    ("o4-mini", 200_000),
    ("o3", 200_000),
    ("o1", 200_000),
    // Anthropic, every current family.
    ("claude", 200_000),
    // Google.
    ("gemini-1.5", 1_048_576),
    ("gemini-2", 1_048_576),
    ("gemini", 32_768),
    // DeepSeek: 128k on the current API, and the reasoner is the same family.
    ("deepseek-reasoner", 128_000),
    ("deepseek", 128_000),
    // Local and open-weight families served through the same endpoint.
    ("qwen", 131_072),
    ("llama-3.1", 131_072),
    ("llama-3.2", 131_072),
    ("llama-3.3", 131_072),
    ("mixtral", 32_768),
    ("mistral", 32_768),
    ("kimi", 131_072),
    ("glm-4", 128_000),
];

/// The window this build knows for `model`, matched case-insensitively on a
/// substring of the id.
///
/// `None` when the table has no entry, which is the honest answer: the caller
/// then assumes a number and says so.
pub fn known_context_window(model: &str) -> Option<u32> {
    let id = model.trim().to_ascii_lowercase();
    if id.is_empty() {
        return None;
    }
    KNOWN_WINDOWS
        .iter()
        .find(|(key, _)| id.contains(key))
        .map(|(_, window)| *window)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value the user set wins over everything, including a listing that says
    /// otherwise: a proxy can truncate below the window the endpoint advertises,
    /// and only the person running the session knows that.
    #[test]
    fn a_user_value_wins_even_against_the_metadata() {
        let (window, source) = resolve_context_window("gpt-4o", Some(64_000), Some(128_000));
        assert_eq!(window, 64_000);
        assert_eq!(source, WindowSource::User);
        assert!(
            !source.needs_warning(),
            "a value the user set is not a guess"
        );

        // And against the table, for a model it does know.
        let (window, source) = resolve_context_window("claude-sonnet-4-5", Some(64_000), None);
        assert_eq!((window, source), (64_000, WindowSource::User));

        // The flag is not the only way to say it: whatever reaches here as the
        // user's value behaves the same, so the tiers are decided in one place.
        let (window, source) = resolve_context_window("unknown-model", Some(32_768), Some(8_192));
        assert_eq!((window, source), (32_768, WindowSource::User));
    }

    /// With no user value the endpoint's own listing decides: it is the only
    /// source that knows about the model actually served.
    #[test]
    fn the_endpoints_listing_outranks_the_table() {
        // gpt-4o is in the table at 128000; the endpoint says the deployment
        // serves 32768. The endpoint is the one that knows.
        let (window, source) = resolve_context_window("gpt-4o", None, Some(32_768));
        assert_eq!(window, 32_768);
        assert_eq!(source, WindowSource::Metadata);
        assert!(!source.needs_warning());

        // A model the table has never heard of is sized by the listing too.
        let (window, source) = resolve_context_window("acme-1", None, Some(65_536));
        assert_eq!((window, source), (65_536, WindowSource::Metadata));
    }

    /// A window of zero is not a window: neither tier may claim it, and it falls
    /// through to the next source rather than sizing a run against nothing.
    #[test]
    fn a_zero_window_is_no_answer() {
        let (window, source) = resolve_context_window("gpt-4o", Some(0), Some(0));
        assert_eq!(window, 128_000);
        assert_eq!(source, WindowSource::Table, "the table still knows gpt-4o");

        let (window, source) = resolve_context_window("acme-1", Some(0), Some(0));
        assert_eq!(
            (window, source),
            (ASSUMED_CONTEXT_WINDOW, WindowSource::Assumed)
        );
    }

    /// The table answers for the families Aivora meets, by a substring of the
    /// id, so a dated or versioned id reads the same as the bare name.
    #[test]
    fn the_table_knows_the_models_aivora_meets() {
        for (model, expected) in [
            ("gpt-4o", 128_000),
            ("gpt-4o-2024-11-20", 128_000),
            ("gpt-4.1-mini", 1_047_576),
            ("gpt-4", 8_192),
            ("o3-mini", 200_000),
            ("claude-sonnet-4-5", 200_000),
            ("CLAUDE-3-5-HAIKU", 200_000),
            ("gemini-2.5-pro", 1_048_576),
            ("deepseek-chat", 128_000),
            ("qwen2.5-coder-32b-instruct", 131_072),
            ("llama-3.1-70b", 131_072),
        ] {
            assert_eq!(
                known_context_window(model),
                Some(expected),
                "{model} should be known"
            );
        }
        // The more specific key has to win, or gpt-4.1 would be read as gpt-4.
        assert_ne!(
            known_context_window("gpt-4.1"),
            known_context_window("gpt-4")
        );
        for unknown in ["acme-1", "", "   ", "my-finetune"] {
            assert_eq!(known_context_window(unknown), None, "{unknown:?}");
        }
    }

    /// Nothing knowing the model ends in the documented assumption, and the
    /// source says so: that is the only case a run warns about, and the warning
    /// names the number and every way to replace it.
    #[test]
    fn nothing_known_ends_in_the_assumed_window_and_says_so() {
        let (window, source) = resolve_context_window("acme-1", None, None);
        assert_eq!(window, ASSUMED_CONTEXT_WINDOW);
        assert_eq!(window, 128_000, "the documented assumption");
        assert_eq!(source, WindowSource::Assumed);
        assert!(source.needs_warning());

        let warning = assumed_window_warning("acme-1", window);
        assert!(warning.starts_with("warning:"), "{warning}");
        assert!(warning.contains("acme-1"), "{warning}");
        assert!(warning.contains("assuming 128000 tokens"), "{warning}");
        for way in [
            "--context-window",
            "AIVORA_CONTEXT_WINDOW",
            "context_window",
        ] {
            assert!(warning.contains(way), "{way} is missing from {warning}");
        }
    }
}
