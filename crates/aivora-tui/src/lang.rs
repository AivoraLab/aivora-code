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
        en: "Context ({} tokens · window unknown)",
        vi: "Context ({} tokens · chưa rõ context window)",
    };
    /// The title when one was resolved: the share, then both counts.
    pub const TITLE: Words = Words {
        en: "Context  {} ({} of {} tokens)",
        vi: "Context  {} ({} trên {} token)",
    };
    /// The mark above the bar, at the share the agent compacts at.
    pub const MARK: Words = Words {
        en: "auto-compact at {percent}% ▼",
        vi: "auto-compact tại {percent}% ▼",
    };
    /// The line the plain form prints once the conversation is over that share.
    pub const OVERFLOW: Words = Words {
        en: "over the auto-compact threshold: {} of {} tokens",
        vi: "quá ngưỡng auto-compact: {} trên {} tokens",
    };

    /// The title row for a breakdown, with or without a window.
    pub fn title(lang: Lang, used: &str, window: Option<(&str, &str)>) -> String {
        match window {
            Some((percent, limit)) => TITLE
                .of(lang)
                .replacen("{}", percent, 1)
                .replacen("{}", used, 1)
                .replacen("{}", limit, 1),
            None => UNKNOWN_WINDOW.of(lang).replacen("{}", used, 1),
        }
    }

    /// The mark above the bar, for the share the agent compacts at.
    pub fn mark(lang: Lang, percent: u64) -> String {
        MARK.of(lang).replace("{percent}", &percent.to_string())
    }

    /// The overflow line, for a count and the window it is a share of.
    pub fn overflow(lang: Lang, used: &str, limit: &str) -> String {
        OVERFLOW
            .of(lang)
            .replacen("{}", used, 1)
            .replacen("{}", limit, 1)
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
    pub const KEY_NONE: Words = Words {
        en: " · no key needed",
        vi: " · không cần key",
    };
    pub const KEY_ENV: Words = Words {
        en: " · env name",
        vi: " · dạng env",
    };
    pub const KEY_INLINE: Words = Words {
        en: " · key inline",
        vi: " · dạng key",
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
