//! The two languages the surface speaks, and the words each one uses.
//!
//! The crate keeps its own [`Lang`] rather than borrowing the config crate's: this
//! crate is the last in the chain and depends on no other crate in the workspace,
//! so the word a config file holds is translated once, at the seam where the
//! binary hands the surface its [`Options`](crate::Options), and everything inside
//! the surface is this type.
//!
//! The words are grouped by the surface that draws them, and each one is a
//! [`Words`] pair rather than a function per string: a translation cannot be
//! missing because the pair is one value, and the lookup is `Words::of(lang)` —
//! a `fn(lang) -> &'static str` with the two answers written beside each other
//! instead of in a `match` a hundred arms long. What a sentence needs more than a
//! word for — a count, a plural, two counts and a conjunction — is the one
//! function that composes it, in this module, where both renderings sit together.
//!
//! Every draw path already holds a `Lang` one way or another: `App` carries the
//! one the binary was started with, and a dock carries a copy of it. So a drawing
//! function gains at most one `Lang` parameter, and never a struct of strings.

use std::fmt::Display;

/// The language the interface speaks.
///
/// Two, because two are written, and English is the default: an installation that
/// has configured nothing has not chosen a language either, and English is the
/// choice that asks the fewest readers to learn something first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    /// English, the default.
    #[default]
    En,
    /// Vietnamese.
    Vi,
}

impl Lang {
    /// The word this language is written as, in the config file and after
    /// `/lang`.
    pub fn as_str(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Vi => "vi",
        }
    }

    /// The language a word names, or `None` for anything else.
    ///
    /// Case and surrounding space are forgiven because this is typed by hand after
    /// a slash command; an unknown word is `None` rather than the default, so the
    /// surface can say "that is not a language" instead of silently doing nothing.
    pub fn parse(text: &str) -> Option<Lang> {
        match text.trim().to_ascii_lowercase().as_str() {
            "en" | "english" => Some(Lang::En),
            "vi" | "vietnamese" | "tieng-viet" => Some(Lang::Vi),
            _ => None,
        }
    }

    /// Every language, in the order a chooser should offer them.
    pub fn all() -> &'static [Lang] {
        &[Lang::En, Lang::Vi]
    }

    /// The name of this language in itself, for the line `/lang` prints back.
    pub fn label(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Vi => "Tiếng Việt",
        }
    }
}

/// One thing said in both languages.
///
/// A pair rather than two named constants, so a surface cannot be given the
/// English of one sentence and the Vietnamese of another, and so a table that has
/// to stay `const` — a dock's foot, whose buttons are pressed by index — can hold
/// the pair until the frame knows which language to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Words {
    pub en: &'static str,
    pub vi: &'static str,
}

impl Words {
    /// The same words in both languages, for what is not a sentence: a key's name,
    /// a number's unit, a word the protocol itself spells.
    pub const fn same(text: &'static str) -> Words {
        Words { en: text, vi: text }
    }

    /// The words in `lang`.
    pub const fn of(self, lang: Lang) -> &'static str {
        match lang {
            Lang::En => self.en,
            Lang::Vi => self.vi,
        }
    }
}

/// The banner the transcript opens with: the greeting beside the shark, and the
/// one key that explains the rest.
pub mod banner {
    use super::Words;

    /// The greeting when the run names no model.
    pub const GREETING: Words = Words {
        en: "Hello · Kaiyo Shark on watch",
        vi: "Chào cậu · Kaiyo Shark trông chừng",
    };
    /// The greeting when it does, before the model's name.
    pub const GREETING_NAMED: Words = Words {
        en: "Hello · ",
        vi: "Chào cậu · ",
    };
    /// Before `/help`.
    pub const HELP_LEAD: Words = Words {
        en: "Type ",
        vi: "Gõ ",
    };
    /// After it.
    pub const HELP_TAIL: Words = Words {
        en: " to list the commands",
        vi: " để xem danh sách lệnh",
    };
}

/// The running line and the footer: what a turn is doing, how to stop it, and
/// where the reader is.
pub mod loading {
    use super::Words;

    /// The words of the stop button, after the key that names it.
    ///
    /// The button is found again by these words when the click target is read back
    /// off the drawn line, so the pair is what keeps the target on the cells the
    /// pointer can see in either language.
    pub const STOP_WORDS: Words = Words {
        en: " cancel",
        vi: " huỷ",
    };
}

/// The one line at the bottom of the frame.
pub mod footer {
    use super::Words;

    /// The way to the session list, with the separator that ties it to the path.
    pub const SESSIONS_HINT: Words = Words {
        en: "← sessions · ",
        vi: "← phiên · ",
    };
    /// The word of that hint on its own, for the two spans a hover repaints.
    pub const SESSIONS_WORD: Words = Words {
        en: "sessions",
        vi: "phiên",
    };
    /// Before the branch's name.
    pub const BRANCH: Words = Words {
        en: "branch ",
        vi: "nhánh ",
    };
}

/// The line a finished turn is closed with: what it spent, what the session has
/// spent, what it ran and how long it took.
///
/// A module of its own because the words are a row's rather than a sentence's:
/// each one is the same few letters in both languages, and what varies is where
/// the count goes around them.
pub mod spend {
    use super::{Lang, Words};

    /// The turn's own two counts. The count comes first, as in the footer's
    /// `23k`, because these two are read as a pair and compared with each other.
    const IN: Words = Words {
        en: "{count} in",
        vi: "{count} vào",
    };
    const OUT: Words = Words {
        en: "{count} out",
        vi: "{count} ra",
    };
    /// The session's running total, which both of the above are a part of: one
    /// figure, so a reader watches one number grow rather than four.
    const SESSION: Words = Words {
        en: "session {count}",
        vi: "cả phiên {count}",
    };
    /// The tool calls the turn ran, for a count of exactly one and for every
    /// other count: English inflects the noun, Vietnamese does not.
    const ONE_TOOL: Words = Words {
        en: "1 tool call",
        vi: "1 lần gọi công cụ",
    };
    const MANY_TOOLS: Words = Words {
        en: "{count} tool calls",
        vi: "{count} lần gọi công cụ",
    };

    /// The turn's input, as the line writes it: `1.2k in`.
    pub fn counted_in(lang: Lang, count: &str) -> String {
        IN.of(lang).replace("{count}", count)
    }

    /// The turn's output, as the line writes it: `340 out`.
    pub fn counted_out(lang: Lang, count: &str) -> String {
        OUT.of(lang).replace("{count}", count)
    }

    /// The session's total, as the line writes it: `session 5.6k`.
    pub fn session(lang: Lang, count: &str) -> String {
        SESSION.of(lang).replace("{count}", count)
    }

    /// The tool calls of the turn, or nothing for a turn that ran none: a part of
    /// the line that has nothing in it is left out rather than written as a zero.
    pub fn tools(lang: Lang, count: usize) -> Option<String> {
        match count {
            0 => None,
            1 => Some(ONE_TOOL.of(lang).to_string()),
            count => Some(MANY_TOOLS.of(lang).replace("{count}", &count.to_string())),
        }
    }
}

/// The transcript: what a finished turn did, in one line, and the two labels its
/// items carry.
pub mod transcript {
    use super::{Display, Lang, Words};

    /// The reasoning item's name.
    pub const THOUGHT: Words = Words {
        en: "Thought",
        vi: "Suy nghĩ",
    };
    /// A step count, for a copied conversation: `Ran 3 steps`.
    pub const STEPS: Words = Words {
        en: "Ran {} steps",
        vi: "Đã chạy {} bước",
    };

    /// The summary line a finished turn folds to, from how many tools it ran and
    /// whether it thought at all.
    ///
    /// A function rather than a template because English and Vietnamese place the
    /// count differently and neither reads as a sentence with the count dropped
    /// into a hole: `1 command` and `3 commands` are two words, and so are `1 lệnh`
    /// and `3 lệnh`.
    pub fn turn_label(lang: Lang, tools: usize, thought: bool) -> String {
        match (tools, thought) {
            (0, _) => Words {
                en: "Thought it over",
                vi: "Đã suy nghĩ",
            }
            .of(lang)
            .to_string(),
            (1, false) => Words {
                en: "Ran 1 command",
                vi: "Đã chạy 1 lệnh",
            }
            .of(lang)
            .to_string(),
            (1, true) => Words {
                en: "Ran 1 command and thought it over",
                vi: "Đã chạy 1 lệnh, đã suy nghĩ",
            }
            .of(lang)
            .to_string(),
            (n, false) => Words {
                en: "Ran {n} commands",
                vi: "Đã chạy {n} lệnh",
            }
            .of(lang)
            .replace("{n}", &n.to_string()),
            (n, true) => Words {
                en: "Ran {n} commands and thought it over",
                vi: "Đã chạy {n} lệnh, đã suy nghĩ",
            }
            .of(lang)
            .replace("{n}", &n.to_string()),
        }
    }

    /// A step count for a copied conversation: `Ran 3 steps`.
    pub fn steps(lang: Lang, count: impl Display) -> String {
        STEPS.of(lang).replace("{}", &count.to_string())
    }

    /// The counts the status row carries: `todos 3/7 · 2 jobs`, and nothing when
    /// the run holds neither.
    pub fn activity(lang: Lang, todos: Option<(usize, usize)>, jobs: usize) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some((done, total)) = todos {
            parts.push(
                Words {
                    en: "todos {done}/{total}",
                    vi: "việc {done}/{total}",
                }
                .of(lang)
                .replace("{done}", &done.to_string())
                .replace("{total}", &total.to_string()),
            );
        }
        match jobs {
            0 => {}
            1 => parts.push(
                Words {
                    en: "1 job",
                    vi: "1 tiến trình",
                }
                .of(lang)
                .to_string(),
            ),
            jobs => parts.push(
                Words {
                    en: "{jobs} jobs",
                    vi: "{jobs} tiến trình",
                }
                .of(lang)
                .replace("{jobs}", &jobs.to_string()),
            ),
        }
        parts.join(" · ")
    }
}

/// The plan bar above the composer.
pub mod todo {
    use super::Words;

    /// What a finished plan says in place of a step's name.
    pub const DONE: Words = Words {
        en: "done",
        vi: "xong",
    };
}

/// The panel a plan the agent offered is answered on: its name, the three
/// choices, and the keys that reach them.
///
/// The choices are numbered in the order they are drawn, so the number is the key
/// and the words are what the reader is choosing between.
pub mod plan {
    use super::Words;

    /// What the panel calls the plan when it recorded no steps: the words alone.
    pub const TITLE: Words = Words {
        en: "Plan ready — run it, revise it or drop it",
        vi: "Kế hoạch đã sẵn sàng — chạy, sửa lại hoặc bỏ",
    };
    /// The same, with how many steps the plan came with.
    pub const TITLE_STEPS: Words = Words {
        en: "Plan ready · {steps} steps — run it, revise it or drop it",
        vi: "Kế hoạch đã sẵn sàng · {steps} bước — chạy, sửa lại hoặc bỏ",
    };
    /// The three answers, in the order they are drawn and numbered.
    pub const CHOICES: [Words; 3] = [
        Words {
            en: "Run the plan",
            vi: "Chạy kế hoạch",
        },
        Words {
            en: "Revise it",
            vi: "Sửa lại",
        },
        Words {
            en: "Cancel",
            vi: "Bỏ",
        },
    ];
    /// The keys under them, while the three choices are what the reader is
    /// choosing between.
    pub const KEYS: Words = Words {
        en: "  ↑↓ choose · Enter confirm · Esc cancel",
        vi: "  ↑↓ chọn · Enter xác nhận · Esc bỏ",
    };
    /// The same keys while the middle answer's composer is open: the words typed
    /// there are sent by `Enter`, and `Esc` goes back to the choices rather than
    /// dropping the plan.
    pub const KEYS_TYPING: Words = Words {
        en: "  Enter send · Esc back to the choices",
        vi: "  Enter gửi · Esc quay lại các lựa chọn",
    };
    /// The lead of that composer, before the reader's words.
    pub const DRAFT: Words = Words {
        en: "  › ",
        vi: "  › ",
    };
    /// What a reading that was cut says about the rest: `… {n} more rows`.
    pub const MORE: Words = Words {
        en: "… {n} more rows",
        vi: "… {n} dòng nữa",
    };
}

/// The permission gate's question, in the slot the composer would have used.
pub mod gate {
    use super::Words;

    /// The three answers, in the order they are drawn and numbered.
    pub const OPTIONS: [Words; 3] = [
        Words {
            en: "Allow once",
            vi: "Cho phép một lần",
        },
        Words {
            en: "Always allow (session)",
            vi: "Cho phép luôn (session)",
        },
        Words {
            en: "Deny",
            vi: "Từ chối",
        },
    ];
    /// The keys under them.
    pub const KEYS: Words = Words {
        en: "  ↑↓ choose · Enter confirm · Esc deny",
        vi: "  ↑↓ chọn · Enter xác nhận · Esc từ chối",
    };
    /// The title of the block the question is drawn in.
    pub const TITLE: Words = Words {
        en: " ? Agent asks ",
        vi: " ? Agent hỏi cậu ",
    };
}

/// What a copy of the selection says back.
pub mod copy {
    use super::{Lang, Words};

    /// The refusal, when the machine has no clipboard to hand.
    pub const NO_CLIPBOARD: Words = Words {
        en: "copy failed: no clipboard",
        vi: "chưa copy được: không có clipboard",
    };

    /// The confirmation: how many lines went to the clipboard.
    pub fn copied(lang: Lang, lines: usize) -> String {
        Words {
            en: "copied {lines} lines",
            vi: "đã copy {lines} dòng",
        }
        .of(lang)
        .replace("{lines}", &lines.to_string())
    }
}

/// The `/context` dock.
pub mod context {
    use super::{Lang, Words};

    /// The title when nobody resolved a window to measure against.
    pub const UNKNOWN_WINDOW: Words = Words {
        en: "Context ({} {unit} · window unknown)",
        vi: "Context ({} {unit} · chưa rõ context window)",
    };
    /// The title when one was resolved: the share, then both counts.
    pub const TITLE: Words = Words {
        en: "Context  {} ({} of {} {unit})",
        vi: "Context  {} ({} trên {} {unit})",
    };
    /// The mark above the bar, at the share the agent compacts at.
    pub const MARK: Words = Words {
        en: "auto-compact at {percent}% ▼",
        vi: "auto-compact tại {percent}% ▼",
    };
    /// The line the plain form prints once the conversation is over that share.
    pub const OVERFLOW: Words = Words {
        en: "over the auto-compact threshold: {} of {} {unit}",
        vi: "quá ngưỡng auto-compact: {} trên {} {unit}",
    };

    /// The six parts of the window, in the order the bar paints them: the
    /// legend's own names for them. `system prompt`, `skill` and `tool` are the
    /// words the documents use, so they are kept as they are; the rest are said
    /// in the language the dock was started in.
    pub const SYSTEM_PROMPT: Words = Words::same("System prompt");
    pub const TOOL_DEFINITIONS: Words = Words {
        en: "Tool definitions",
        vi: "Định nghĩa tool",
    };
    pub const SKILLS: Words = Words {
        en: "Skills",
        vi: "Skill",
    };
    pub const CONVERSATION: Words = Words {
        en: "Conversation",
        vi: "Hội thoại",
    };
    pub const FREE_SPACE: Words = Words {
        en: "Free space",
        vi: "Chỗ trống",
    };
    pub const COMPACTION_BUFFER: Words = Words {
        en: "Compaction buffer",
        vi: "Đệm compaction",
    };

    /// The unit a count is measured in, for a count of exactly one and for every
    /// other count: English inflects the plural, Vietnamese does not inflect it
    /// at all, so the two pairs share the Vietnamese word.
    pub const ONE_TOKEN: Words = Words {
        en: "token",
        vi: "token",
    };
    pub const MANY_TOKENS: Words = Words {
        en: "tokens",
        vi: "token",
    };

    /// The unit a count is measured in: the one place the singular is decided, so
    /// a row that says `1 token` and a row that says `9k tokens` agree.
    pub fn unit(lang: Lang, count: u64) -> &'static str {
        if count == 1 {
            ONE_TOKEN.of(lang)
        } else {
            MANY_TOKENS.of(lang)
        }
    }

    /// A count and the unit it is measured in, the way a legend row writes it:
    /// `9k tokens`.
    pub fn counted(lang: Lang, count: u64, text: &str) -> String {
        format!("{text} {}", unit(lang, count))
    }

    /// The one button of the dock's foot: the key's own name is a key's name in
    /// both languages, and what it does is not, so the pair carries the space
    /// that separates the two.
    pub const CLOSE: Words = Words {
        en: " close",
        vi: " đóng",
    };

    /// The title row for a breakdown, with or without a window.
    ///
    /// `used` is the way the count spent is written and the count itself, and
    /// `window` is the share, the count the window holds as it is written, and
    /// that count as a number — because the unit the sentence ends in follows the
    /// number and not the abbreviation of it.
    pub fn title(lang: Lang, used: (&str, u64), window: Option<(&str, &str, u64)>) -> String {
        match window {
            Some((percent, limit_text, limit)) => TITLE
                .of(lang)
                .replacen("{}", percent, 1)
                .replacen("{}", used.0, 1)
                .replacen("{}", limit_text, 1)
                .replace("{unit}", unit(lang, limit)),
            None => UNKNOWN_WINDOW
                .of(lang)
                .replacen("{}", used.0, 1)
                .replace("{unit}", unit(lang, used.1)),
        }
    }

    /// The mark above the bar, for the share the agent compacts at.
    pub fn mark(lang: Lang, percent: u64) -> String {
        MARK.of(lang).replace("{percent}", &percent.to_string())
    }

    /// The overflow line, for a count and the window it is a share of.
    pub fn overflow(lang: Lang, used: &str, limit: &str, limit_count: u64) -> String {
        OVERFLOW
            .of(lang)
            .replacen("{}", used, 1)
            .replacen("{}", limit, 1)
            .replace("{unit}", unit(lang, limit_count))
    }
}

/// The queue strip: the messages that wait their turn, and the two keys that
/// spend them. `Queued` itself is the same word in both languages, and the two
/// buttons are not.
pub mod queue {
    use super::Words;

    /// Enter's words: steer the head into the turn that is running.
    pub const STEER: Words = Words {
        en: " send now",
        vi: " chèn ngay",
    };
    /// Ctrl+C's words: drop the tail.
    pub const DROP: Words = Words {
        en: " drop the last",
        vi: " huỷ tin cuối",
    };
}

/// The `/model` dock.
pub mod model {
    use super::Words;

    /// What the dock calls itself, in the accent at the top of the panel.
    pub const TITLE: Words = Words {
        en: "Select Model",
        vi: "Chọn model",
    };
    /// The form's own name, under the title: one that adds a profile and one that
    /// writes over the profile it was opened from.
    pub const FORM_ADD: Words = Words {
        en: "Add model",
        vi: "Thêm model",
    };
    pub const FORM_EDIT: Words = Words {
        en: "Edit model",
        vi: "Sửa model",
    };
    /// The search field before anything is typed into it, with the space the
    /// field keeps for the query.
    pub const SEARCH_FIELD: Words = Words {
        en: " Search models",
        vi: " Tìm model",
    };
    /// The prompt that asks for a window, while `ctx` is being typed into it.
    pub const CTX_PROMPT: Words = Words {
        en: "ctx window ",
        vi: "cửa sổ ctx ",
    };

    /// The one line the list says when nothing matches.
    pub const NO_MATCH: Words = Words {
        en: "no model matches",
        vi: "không có model nào khớp",
    };
    /// The last row of the list: the way into the form.
    pub const ADD_ROW: Words = Words {
        en: "+ Add a model / provider",
        vi: "+ Thêm model / provider mới",
    };
    /// What the form says while the endpoint is being asked for its ids.
    pub const LOADING: Words = Words {
        en: "loading /models...",
        vi: "đang tải /models...",
    };

    /// The foot of the form, by key: what each cell answers to.
    pub const NEXT_FIELD: Words = Words {
        en: "next field",
        vi: "chuyển ô",
    };
    pub const NEXT_CELL: Words = Words {
        en: "next cell",
        vi: "ô sau",
    };
    pub const SAVE: Words = Words {
        en: "save",
        vi: "lưu",
    };
    pub const FETCH: Words = Words {
        en: "load /models",
        vi: "tải /models",
    };
    pub const FETCH_AGAIN: Words = Words {
        en: "reload /models",
        vi: "tải lại /models",
    };
    pub const BACK: Words = Words {
        en: "back",
        vi: "quay lại",
    };
    pub const PICK_MODEL: Words = Words {
        en: "choose model",
        vi: "chọn model",
    };
    pub const FILL_MODEL: Words = Words {
        en: "fill the model",
        vi: "điền model",
    };
    pub const CLOSE_LIST: Words = Words {
        en: "close the list",
        vi: "đóng danh sách",
    };
    pub const BASE_URL: Words = Words {
        en: "choose a saved base url",
        vi: "chọn base url có sẵn",
    };

    /// The list's own foot.
    pub const MOVE: Words = Words {
        en: "move",
        vi: "di chuyển",
    };
    pub const APPLY_AND_SAVE: Words = Words {
        en: "apply and save",
        vi: "áp dụng và lưu",
    };
    pub const THIS_SESSION: Words = Words {
        en: "this session",
        vi: "chỉ phiên này",
    };
    pub const SEARCH: Words = Words {
        en: "search",
        vi: "tìm kiếm",
    };
    pub const CLOSE: Words = Words {
        en: "close",
        vi: "đóng",
    };
    pub const ADD: Words = Words {
        en: "add a model",
        vi: "thêm model",
    };
    pub const EDIT: Words = Words {
        en: "edit",
        vi: "sửa",
    };
    pub const DELETE: Words = Words {
        en: "delete",
        vi: "xoá",
    };

    /// The notes the panel writes itself: a refusal it can decide alone.
    pub const ID_EMPTY: Words = Words {
        en: "the id cannot be empty",
        vi: "id không được để trống",
    };
    pub const MODEL_EMPTY: Words = Words {
        en: "the model cannot be empty",
        vi: "model không được để trống",
    };
    pub const ID_SHAPE: Words = Words {
        en: "id {id:?} may use a-z, 0-9, - and _ only",
        vi: "id {id:?} chỉ dùng a-z, 0-9, - và _",
    };
    pub const ID_TAKEN: Words = Words {
        en: "id {id:?} is already in the config",
        vi: "id {id:?} đã có trong cấu hình",
    };
    pub const ONLY_RUNNING: Words = Words {
        en: "this is the only model running",
        vi: "đây là model duy nhất đang chạy",
    };
    pub const ONLY_IN_CONFIG: Words = Words {
        en: "this is the only model in the config",
        vi: "đây là model duy nhất trong config",
    };
    pub const CANNOT_DELETE: Words = Words {
        en: "cannot delete {}: {}",
        vi: "không xoá được {}: {}",
    };
    pub const CONFIRM_DELETE: Words = Words {
        en: "press d again to delete {}",
        vi: "bấm d lần nữa để xoá {}",
    };

    /// The three shapes a key cell can be in, as the form labels it.
    ///
    /// Each one begins with the space that separates it from the caret in front
    /// of it and carries no separator of its own: the label column already stands
    /// before the cell, so a `·` here would be a second one.
    pub const KEY_NONE: Words = Words {
        en: " no key needed",
        vi: " không cần key",
    };
    pub const KEY_ENV: Words = Words {
        en: " env name",
        vi: " dạng env",
    };
    pub const KEY_INLINE: Words = Words {
        en: " key inline",
        vi: " dạng key",
    };
}

/// The `/skills` dock.
pub mod skills {
    use super::{Lang, Words};

    /// The one line the list says when nothing matches.
    pub const NO_MATCH: Words = Words {
        en: "no skill matches",
        vi: "không có skill nào khớp",
    };
    /// The foot, by key.
    pub const MOVE: Words = Words {
        en: "choose",
        vi: "chọn",
    };
    pub const TOGGLE: Words = Words {
        en: "on/off",
        vi: "bật/tắt",
    };
    pub const FILTER: Words = Words {
        en: "filter",
        vi: "lọc",
    };
    pub const SAVE: Words = Words {
        en: "save",
        vi: "lưu",
    };
    pub const THIS_SESSION: Words = Words {
        en: "this session",
        vi: "chỉ phiên này",
    };
    pub const CLOSE: Words = Words {
        en: "close",
        vi: "đóng",
    };

    /// The title row: the name, how many are on, and what they cost the prompt.
    pub fn title(lang: Lang, enabled: usize, total: usize, tokens: &str) -> String {
        Words {
            en: "{TITLE} · {enabled}/{total} on (~{tokens} tok)",
            vi: "{TITLE} · {enabled}/{total} bật (~{tokens} tok)",
        }
        .of(lang)
        .replace("{TITLE}", crate::skills_panel::TITLE)
        .replace("{enabled}", &enabled.to_string())
        .replace("{total}", &total.to_string())
        .replace("{tokens}", tokens)
    }
}

/// The `/mcp` dock.
pub mod mcp {
    use super::{Lang, Words};

    /// The one line the list says when the config declares no server.
    pub const NO_SERVERS: Words = Words {
        en: "no MCP server is configured",
        vi: "chưa cấu hình server MCP nào",
    };
    /// The foot, by key.
    pub const MOVE: Words = Words {
        en: "move",
        vi: "chọn",
    };
    pub const TOGGLE: Words = Words {
        en: "on/off",
        vi: "bật/tắt",
    };
    pub const RELOAD: Words = Words {
        en: "reload",
        vi: "nạp lại",
    };
    pub const SAVE: Words = Words {
        en: "save",
        vi: "lưu",
    };
    pub const CLOSE: Words = Words {
        en: "close",
        vi: "đóng",
    };
    /// The second preview row, for a server that has not failed.
    pub const NO_TOOLS: Words = Words {
        en: "publishes no tools yet",
        vi: "chưa công bố tool nào",
    };
    pub const OFF: Words = Words {
        en: "off — Space turns it back on",
        vi: "đang tắt — Space để bật lại",
    };
    pub const IDLE: Words = Words {
        en: "not connected — r tries again",
        vi: "chưa kết nối — r để thử lại",
    };
    /// The title's count: how many servers are on, out of how many there are.
    pub const ON: Words = Words {
        en: "on",
        vi: "bật",
    };

    /// The title row: the name, the count of servers on, and the size of the
    /// surface they add to the request.
    pub fn title(lang: Lang, enabled: usize, total: usize, tools: usize) -> String {
        Words {
            en: "{TITLE} · {enabled}/{total} on · {tools} tools",
            vi: "{TITLE} · {enabled}/{total} bật · {tools} tool",
        }
        .of(lang)
        .replace("{TITLE}", crate::mcp_panel::TITLE)
        .replace("{enabled}", &enabled.to_string())
        .replace("{total}", &total.to_string())
        .replace("{tools}", &tools.to_string())
    }
}

/// The `/settings` dock.
pub mod settings {
    use super::{Lang, Words};

    /// The panel's title, said once at the top of the dock in the accent colour.
    pub const TITLE: Words = Words {
        en: "Settings",
        vi: "Cài đặt",
    };
    /// The five rows, by the name of the setting each one holds.
    pub const LANGUAGE: Words = Words {
        en: "Language",
        vi: "Ngôn ngữ",
    };
    pub const AUTO_UPDATE: Words = Words {
        en: "Auto-update",
        vi: "Tự cập nhật",
    };
    pub const CO_AUTHOR: Words = Words {
        en: "Commit co-author",
        vi: "Co-author commit",
    };
    /// The row that decides whether a finished turn is closed with what it cost.
    pub const TURN_LINE: Words = Words {
        en: "Turn line",
        vi: "Dòng cuối lượt",
    };
    pub const MODE: Words = Words {
        en: "Permission mode",
        vi: "Chế độ quyền",
    };
    /// The sentence under the list, about what the chosen setting decides.
    pub const LANGUAGE_HINT: Words = Words {
        en: "the words every frame and every line is drawn in",
        vi: "ngôn ngữ của mọi khung hình và mọi dòng chữ",
    };
    pub const AUTO_UPDATE_HINT: Words = Words {
        en: "look for a newer release when a run starts",
        vi: "tìm bản phát hành mới khi bắt đầu chạy",
    };
    pub const CO_AUTHOR_HINT: Words = Words {
        en: "the commits a run writes carry the co-author trailer",
        vi: "commit do phiên này viết mang dòng co-author",
    };
    pub const TURN_LINE_HINT: Words = Words {
        en: "close a finished turn with its tokens, the session's, its tool calls and its clock",
        vi: "khép mỗi lượt bằng token của lượt, của phiên, số lần gọi công cụ và thời gian chạy",
    };
    pub const MODE_HINT: Words = Words {
        en: "what the gate lets through without asking",
        vi: "cổng cho qua mà không hỏi lại",
    };
    /// The two values a switch holds.
    pub const ON: Words = Words {
        en: "on",
        vi: "bật",
    };
    pub const OFF: Words = Words {
        en: "off",
        vi: "tắt",
    };
    /// The foot, by key.
    pub const MOVE: Words = Words {
        en: "move",
        vi: "chọn",
    };
    pub const VALUE: Words = Words {
        en: "value",
        vi: "giá trị",
    };
    pub const CHANGE: Words = Words {
        en: "change",
        vi: "đổi",
    };
    pub const CLOSE: Words = Words {
        en: "close",
        vi: "đóng",
    };

    /// The word a switch holds, in `lang`: the row and the request that writes it
    /// are the same two answers.
    pub fn on_off(lang: Lang, on: bool) -> &'static str {
        if on {
            ON.of(lang)
        } else {
            OFF.of(lang)
        }
    }

    /// The title row.
    pub fn title(lang: Lang) -> &'static str {
        TITLE.of(lang)
    }
}

/// The Sessions page: its title and search field, the filter line under them,
/// the keys at its foot, the help screen it opens, and the words it says back
/// when it refuses to move a session.
pub mod sessions {
    use super::{Lang, Words};

    /// The page's title.
    pub const TITLE: Words = Words {
        en: "Sessions",
        vi: "Phiên",
    };
    /// The search field before anything is typed into it, with the space the
    /// field keeps for the query.
    pub const SEARCH: Words = Words {
        en: " Search sessions",
        vi: " Tìm phiên",
    };
    /// The folder column's first row, which stands for every directory.
    pub const ALL: Words = Words {
        en: "All",
        vi: "Tất cả",
    };

    /// The four filters on the line under the search. Each label begins with
    /// the space that separates it from the key letter in front of it, so the
    /// two halves meet without the view counting columns.
    pub const SORT_ACTIVITY: Words = Words {
        en: " sorted by activity",
        vi: " sắp theo hoạt động",
    };
    /// The other order the list can be read in.
    pub const SORT_NAME: Words = Words {
        en: " sorted by name",
        vi: " sắp theo tên",
    };
    /// The drawer of filed-away sessions.
    pub const ARCHIVED: Words = Words {
        en: " archived",
        vi: " kho lưu trữ",
    };
    /// The sessions of the directory this process runs in.
    pub const THIS_FOLDER: Words = Words {
        en: " this folder",
        vi: " thư mục này",
    };
    /// The sessions whose directory is not on this disk any more.
    pub const GONE: Words = Words {
        en: " gone folders",
        vi: " thư mục đã mất",
    };

    /// The keys that work while the list has them, in the order a reader learns
    /// them. It is longer than a narrow window can hold and is allowed to be
    /// cut, because the help screen spells every one of them out in full.
    pub const KEYS: Words = Words {
        en: "↑↓ move · ← folders · Enter open · n new session · / search · a archive · r rename · u unread · Space fold · s . c g filters · ? help · Esc close",
        vi: "↑↓ di chuyển · ← thư mục · Enter mở · n phiên mới · / tìm · a lưu trữ · r đổi tên · u chưa đọc · Space gập · s . c g bộ lọc · ? trợ giúp · Esc đóng",
    };
    /// And the keys that work while the search field does. Naming the list's
    /// keys here would be a promise the page cannot keep: they do nothing until
    /// the field gives them back.
    pub const KEYS_SEARCH: Words = Words {
        en: "↑↓ move · →/Enter open · Esc leave the search field",
        vi: "↑↓ di chuyển · →/Enter mở · Esc rời ô tìm",
    };
    /// The rename field's own two keys: one line, saved or dropped.
    pub const KEYS_RENAME: Words = Words {
        en: "Enter save · Esc cancel",
        vi: "Enter lưu · Esc hủy",
    };
    /// The help screen's one key, said the same way the help screen itself says
    /// it.
    pub const KEYS_HELP: Words = Words {
        en: "? or Esc close",
        vi: "? hoặc Esc đóng",
    };

    /// The help screen's first heading: the keys.
    pub const HELP_KEYS: Words = Words {
        en: "Keys",
        vi: "Phím",
    };
    /// Its second: the marks the page draws.
    pub const HELP_MARKS: Words = Words {
        en: "Marks",
        vi: "Ký hiệu",
    };

    /// Every key the page answers and what it does, in the order the help
    /// screen prints them.
    ///
    /// This is the page's whole keyboard in one place: a key that is not here is
    /// not answered by the page, so the help screen cannot promise what the key
    /// handler does not do. `s`, `.`, `c` and `g` share a line because they are
    /// one idea — the filter line under the search — and a reader learns them
    /// together. A key's own name is the same word in both languages; only what
    /// it does is a pair.
    pub const KEY_HELP: [(&str, Words); 13] = [
        (
            "↑ ↓",
            Words {
                en: "move the cursor inside the column that has the keys",
                vi: "di chuyển con trỏ trong cột đang chọn",
            },
        ),
        (
            "←",
            Words {
                en: "to the folder column",
                vi: "sang cột thư mục",
            },
        ),
        (
            "→ Enter",
            Words {
                en: "open the chosen session, or enter the chosen folder",
                vi: "mở phiên đang chọn, hoặc vào thư mục đang chọn",
            },
        ),
        (
            "n",
            Words {
                en: "a new session",
                vi: "phiên mới",
            },
        ),
        (
            "/",
            Words {
                en: "search sessions by name, id and folder",
                vi: "tìm phiên theo tên, mã và thư mục",
            },
        ),
        (
            "a",
            Words {
                en: "archive the chosen session, or unarchive it",
                vi: "lưu trữ phiên đang chọn, hoặc bỏ lưu trữ",
            },
        ),
        (
            "r",
            Words {
                en: "rename the chosen session",
                vi: "đổi tên phiên đang chọn",
            },
        ),
        (
            "u",
            Words {
                en: "switch the chosen session between unread and read",
                vi: "chuyển phiên đang chọn giữa chưa đọc và đã đọc",
            },
        ),
        (
            "Space",
            Words {
                en: "fold or open the child sessions of the chosen session",
                vi: "gập hoặc mở nhóm phiên con của phiên đang chọn",
            },
        ),
        (
            "s . c g",
            Words {
                en: "the filters: sort, archive, this folder, gone folders",
                vi: "bộ lọc: sắp xếp, kho lưu trữ, thư mục này, thư mục đã mất",
            },
        ),
        (
            "PgUp PgDn",
            Words {
                en: "scroll the preview",
                vi: "cuộn phần xem trước",
            },
        ),
        (
            "?",
            Words {
                en: "open or close this help",
                vi: "mở hoặc đóng trợ giúp này",
            },
        ),
        (
            "Esc",
            Words {
                en: "close the page",
                vi: "đóng trang",
            },
        ),
    ];

    /// What the preview says the session is doing. The help screen prints the
    /// very same words beside the same marks, so the page cannot explain one
    /// glyph two ways.
    pub const OPEN_ELSEWHERE: Words = Words {
        en: "Open in another Aivora process",
        vi: "Đang mở ở tiến trình Aivora khác",
    };
    /// The surface is waiting on the reader for an answer.
    pub const WAITING: Words = Words {
        en: "Waiting for your answer",
        vi: "Chờ bạn trả lời",
    };
    /// A turn is running.
    pub const WORKING: Words = Words {
        en: "Running",
        vi: "Đang chạy",
    };
    /// The process driving it stopped mid-turn.
    pub const FAILED: Words = Words {
        en: "The last turn stopped",
        vi: "Lượt trước bị dừng",
    };
    /// The turn ended and the reader has not looked since.
    pub const UNREAD: Words = Words {
        en: "Unread",
        vi: "Chưa đọc",
    };
    /// Nothing to report.
    pub const NOTHING_NEW: Words = Words {
        en: "Nothing new",
        vi: "Không có gì mới",
    };

    /// Said at the foot of the page when the lease on the session belongs to
    /// another live process, where a reader looks after a key did nothing.
    pub const ELSEWHERE_FOOT: Words = Words {
        en: "This session is open in another Aivora process. Close it there, then open it here again.",
        vi: "Phiên này đang mở ở tiến trình Aivora khác. Đóng ở đó rồi mở lại ở đây.",
    };

    /// The summary of a run of steps: the words before the count, and the words
    /// after it, which change with the fold. The view draws the mark between
    /// them, so the two halves are two values rather than one template.
    pub const STEPS_LEAD: Words = Words {
        en: " Ran ",
        vi: " Đã chạy ",
    };
    /// The tail of an open run: the count is a list the reader can close.
    pub const STEPS_OPEN: Words = Words {
        en: " steps · click to fold",
        vi: " bước · bấm để gập",
    };
    /// The tail of a folded run: the count is a list the reader can open.
    pub const STEPS_CLOSED: Words = Words {
        en: " steps · click to open",
        vi: " bước · bấm để mở",
    };

    /// What the page says when it refuses to archive the session it is driving.
    /// The sharper wording is for the moment the surface waits on the reader,
    /// which is when they are least likely to mean it.
    pub const NO_ARCHIVE_WAITING: Words = Words {
        en: "The open session is not archived: it is waiting for your answer.",
        vi: "Không lưu trữ phiên đang mở: phiên này đang chờ bạn trả lời.",
    };
    /// The same refusal with nothing waiting on the reader.
    pub const NO_ARCHIVE_OPEN: Words = Words {
        en: "The open session is not archived.",
        vi: "Không lưu trữ phiên đang mở.",
    };
    /// The refusal for a session another live process holds, which this page
    /// cannot move out from under it.
    pub const NO_ARCHIVE_HELD: Words = Words {
        en: "This session is open in another Aivora process, so it cannot be archived.",
        vi: "Phiên đang mở ở tiến trình Aivora khác, không lưu trữ được.",
    };

    /// How long ago something was written, in one unit: the words around the
    /// count, because the two languages place it differently — English writes
    /// the unit against the number and Vietnamese keeps it apart.
    pub const NOW: Words = Words {
        en: "just now",
        vi: "vừa xong",
    };
    /// The unit of a time counted in minutes.
    pub const MINUTES: Words = Words {
        en: "m",
        vi: "phút",
    };
    /// Hours.
    pub const HOURS: Words = Words {
        en: "h", vi: "giờ"
    };
    /// Days.
    pub const DAYS: Words = Words {
        en: "d",
        vi: "ngày",
    };
    /// Weeks.
    pub const WEEKS: Words = Words {
        en: "w",
        vi: "tuần",
    };

    /// A count and the unit it is counted in, as the list has room to draw it.
    pub fn ago(lang: Lang, count: i64, unit: Words) -> String {
        match lang {
            Lang::En => format!("{count}{} ago", unit.of(lang)),
            Lang::Vi => format!("{count} {} trước", unit.of(lang)),
        }
    }
}

/// The `/help` page's key hints, which `/help` prints under the command list.
pub mod help {
    use super::Words;

    /// The four lines after the commands: a key, what it does, and the mouse.
    pub const KEYS: [Words; 4] = [
        Words {
            en: "keys: Enter sends · Shift+Tab / press the label changes posture · Ctrl+C stops the turn (again quits) · Esc quits",
            vi: "phím: Enter gửi · Shift+Tab / bấm nhãn đổi chế độ · Ctrl+C dừng lượt (lần nữa thoát) · Esc thoát",
        },
        Words {
            en: "scroll: PgUp/PgDn · Ctrl+U/Ctrl+D · Shift+↑/↓ · Home top · End bottom",
            vi: "cuộn: PgUp/PgDn · Ctrl+U/Ctrl+D · Shift+↑/↓ · Home đầu · End cuối",
        },
        Words {
            en: "groups / items: press the ▸/▾ line to open or fold · Ctrl+E opens or folds them all",
            vi: "nhóm / từng mục: bấm dòng ▸/▾ để mở/gập · Ctrl+E mở/gập tất cả",
        },
        Words {
            en: "mouse: wheel 3 lines · drag to select and copy · Shift+drag: the terminal's own selection",
            vi: "chuột: con lăn 3 dòng · kéo để bôi đen rồi copy tự động · Shift+kéo: chọn của terminal",
        },
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default is the language an installation that configured nothing reads,
    /// and a word is parsed the way a person types it.
    #[test]
    fn a_language_is_en_by_default_and_parsed_forgivingly() {
        assert_eq!(Lang::default(), Lang::En);
        assert_eq!(Lang::parse("EN"), Some(Lang::En));
        assert_eq!(Lang::parse(" vi "), Some(Lang::Vi));
        assert_eq!(
            Lang::parse("fr"),
            None,
            "an unknown word is not the default"
        );
        assert_eq!(Lang::all(), &[Lang::En, Lang::Vi]);
        for lang in Lang::all() {
            assert_eq!(Lang::parse(lang.as_str()), Some(*lang), "a word for itself");
        }
    }

    /// Every word has two renderings, and the two differ where a translation
    /// exists: a table that forgot one would hand English to a Vietnamese reader
    /// without failing anything.
    #[test]
    fn the_two_tables_are_both_written() {
        assert_ne!(banner::GREETING.en, banner::GREETING.vi);
        assert_ne!(gate::KEYS.en, gate::KEYS.vi);
        assert_ne!(
            transcript::turn_label(Lang::En, 2, true),
            transcript::turn_label(Lang::Vi, 2, true)
        );
        assert_eq!(
            transcript::turn_label(Lang::Vi, 2, true),
            "Đã chạy 2 lệnh, đã suy nghĩ"
        );
        assert_eq!(transcript::turn_label(Lang::En, 1, false), "Ran 1 command");
        assert_eq!(
            transcript::activity(Lang::Vi, Some((1, 3)), 2),
            "việc 1/3 · 2 tiến trình"
        );
        assert_eq!(copy::copied(Lang::En, 4), "copied 4 lines");
        assert_eq!(mcp::title(Lang::Vi, 2, 3, 5), "MCP · 2/3 bật · 5 tool");
        // The settings dock's own words: the title, and the two a switch is drawn
        // with — the row and the request that writes it are the same two answers.
        assert_eq!(settings::title(Lang::Vi), "Cài đặt");
        assert_eq!(settings::on_off(Lang::Vi, true), "bật");
        assert_eq!(settings::on_off(Lang::Vi, false), "tắt");
        assert_eq!(settings::on_off(Lang::En, true), "on");
        assert_eq!(settings::on_off(Lang::En, false), "off");
    }

    /// The Sessions page's own two tables are both written, and the Vietnamese
    /// one is Vietnamese: a page that forgot a pair would hand English to a
    /// reader who chose Vietnamese without failing anything.
    #[test]
    fn the_sessions_page_speaks_both_languages() {
        for line in [
            sessions::KEYS,
            sessions::KEYS_SEARCH,
            sessions::KEYS_RENAME,
            sessions::KEYS_HELP,
            sessions::ELSEWHERE_FOOT,
            sessions::NO_ARCHIVE_WAITING,
            sessions::NO_ARCHIVE_OPEN,
            sessions::NO_ARCHIVE_HELD,
            sessions::TITLE,
            sessions::SEARCH,
            sessions::ALL,
            sessions::SORT_ACTIVITY,
            sessions::SORT_NAME,
            sessions::ARCHIVED,
            sessions::THIS_FOLDER,
            sessions::GONE,
            sessions::HELP_KEYS,
            sessions::HELP_MARKS,
            sessions::STEPS_LEAD,
            sessions::STEPS_OPEN,
            sessions::STEPS_CLOSED,
            sessions::NOW,
        ] {
            assert_ne!(line.of(Lang::En), line.of(Lang::Vi), "{line:?}");
            assert_ne!(
                line.of(Lang::Vi),
                line.of(Lang::En),
                "the pair is one value, told twice"
            );
        }
        assert_eq!(sessions::KEYS_RENAME.of(Lang::Vi), "Enter lưu · Esc hủy");
        assert!(
            sessions::KEYS.of(Lang::Vi).contains("di chuyển"),
            "the Vietnamese key line is Vietnamese"
        );
        assert!(
            !sessions::KEYS.of(Lang::En).contains("di chuyển"),
            "and the English one is not"
        );

        // Every key the help screen prints has a sentence in both languages.
        for (key, does) in sessions::KEY_HELP {
            assert_ne!(does.of(Lang::En), does.of(Lang::Vi), "{key}");
        }
        assert_eq!(
            sessions::KEY_HELP[0].1.of(Lang::En),
            "move the cursor inside the column that has the keys"
        );

        // A count is composed rather than pasted, and each language places it
        // its own way.
        assert_eq!(sessions::ago(Lang::En, 5, sessions::MINUTES), "5m ago");
        assert_eq!(
            sessions::ago(Lang::Vi, 5, sessions::MINUTES),
            "5 phút trước"
        );
        assert_eq!(sessions::ago(Lang::Vi, 2, sessions::WEEKS), "2 tuần trước");
    }

    /// What each mark stands for is a sentence, so the six of them are two
    /// tables: the preview column and the help screen read the same words.
    #[test]
    fn a_mark_is_explained_in_the_language_it_is_drawn_in() {
        for mark in [
            sessions::OPEN_ELSEWHERE,
            sessions::WAITING,
            sessions::WORKING,
            sessions::FAILED,
            sessions::UNREAD,
            sessions::NOTHING_NEW,
        ] {
            assert_ne!(mark.of(Lang::En), mark.of(Lang::Vi), "{mark:?}");
        }
        assert_eq!(sessions::WAITING.of(Lang::Vi), "Chờ bạn trả lời");
    }

    /// The words that name a key, a protocol state or a number are the same in
    /// both languages rather than translated twice.
    #[test]
    fn what_is_not_a_sentence_says_the_same_thing_twice() {
        let same = Words::same("Ctrl+F");
        assert_eq!(same.of(Lang::En), same.of(Lang::Vi));
        assert_eq!(same.of(Lang::En), "Ctrl+F");
    }
}
