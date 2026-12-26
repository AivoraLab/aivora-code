//! The slash commands a surface offers, in one place.
//!
//! The banner, the TUI's `/help` and the REPL's `/help` used to keep three
//! separate copies of this list, and they drifted: the banner promised
//! commands and `/help` described others. Both now read [`COMMANDS`], and each
//! surface has a test that every name here reaches a handler.
//!
//! The list is data, not behaviour: who answers a command, and how it is
//! drawn, stays with the surface.

use crate::lang::{Lang, Words};

/// One command as the reader sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    /// Name without the leading slash.
    pub name: &'static str,
    /// Argument sketch shown after the name, empty when it takes none.
    pub args: &'static str,
    /// One line saying what it does, in both languages: the palette and both
    /// help pages read the same registry, and a reader who switched with `/lang`
    /// reads the list in the language they chose.
    pub summary: Words,
}

impl Command {
    /// The command as it is typed, e.g. `/model [id]`.
    pub fn usage(&self) -> String {
        if self.args.is_empty() {
            format!("/{}", self.name)
        } else {
            format!("/{} {}", self.name, self.args)
        }
    }
}

/// Every slash command this build answers, in the order `/help` lists them.
pub const COMMANDS: &[Command] = &[
    Command {
        name: "help",
        args: "",
        summary: Words {
            en: "this list",
            vi: "danh sách này",
        },
    },
    Command {
        name: "model",
        args: "[id]",
        summary: Words {
            en: "show or switch the model",
            vi: "xem hoặc đổi model",
        },
    },
    Command {
        name: "lang",
        args: "[en|vi]",
        summary: Words {
            en: "show or change the interface language",
            vi: "xem hoặc đổi ngôn ngữ giao diện",
        },
    },
    Command {
        name: "sessions",
        args: "",
        summary: Words {
            en: "recent sessions in this directory",
            vi: "các phiên gần đây trong thư mục này",
        },
    },
    Command {
        name: "context",
        args: "",
        summary: Words {
            en: "where the model's context window went",
            vi: "cửa sổ context của model đã đi đâu",
        },
    },
    Command {
        name: "skills",
        args: "",
        summary: Words {
            en: "discovered skills",
            vi: "các skill tìm thấy",
        },
    },
    Command {
        name: "mcp",
        args: "",
        summary: Words {
            en: "MCP servers, their tools and their state",
            vi: "server MCP, tool và trạng thái của chúng",
        },
    },
    Command {
        name: "plan",
        args: "",
        summary: Words {
            en: "investigate read-only and propose a plan, then back",
            vi: "điều tra chỉ đọc rồi trình kế hoạch, sau đó quay lại",
        },
    },
    Command {
        name: "settings",
        args: "",
        summary: Words {
            en: "language, update, co-author and permission mode",
            vi: "ngôn ngữ, cập nhật, co-author và chế độ quyền",
        },
    },
    Command {
        name: "compact",
        args: "",
        summary: Words {
            en: "replace the older part of the conversation with a summary",
            vi: "thay phần cũ của hội thoại bằng một bản tóm tắt",
        },
    },
    Command {
        name: "quit",
        args: "",
        summary: Words {
            en: "exit",
            vi: "thoát",
        },
    },
];

/// Whether `name` is a command this build answers. `exit` is accepted as a
/// synonym of `quit` by both surfaces, and is not listed separately.
pub fn is_known(name: &str) -> bool {
    COMMANDS.iter().any(|command| command.name == name) || name == "exit"
}

/// The serialized line the transcript banner opens with: every command, in one
/// row. Short on purpose — it sits under the greeting, not in a help page.
pub fn banner() -> String {
    banner_lines(usize::MAX).concat()
}

/// The banner's command row, wrapped to `width` columns.
///
/// The row lists every command, so it outgrew the column beside the shark once
/// `/compact` arrived; wrapping keeps the whole list readable instead of
/// clipping the tail mid-name.
pub fn banner_lines(width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for command in COMMANDS {
        let item = format!("/{}", command.name);
        let candidate = if current.is_empty() {
            item.clone()
        } else {
            format!("{current} · {item}")
        };
        if !current.is_empty() && candidate.chars().count() > width {
            lines.push(current);
            current = item;
        } else {
            current = candidate;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// The `/help` answer: one line per command, in `lang`.
pub fn help(lang: Lang) -> String {
    COMMANDS
        .iter()
        .map(|command| format!("{:<16}{}", command.usage(), command.summary.of(lang)))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The banner and the help page are generated from the same list, so a
    /// command cannot be advertised in one and missing from the other.
    #[test]
    fn the_banner_and_the_help_page_list_the_same_commands() {
        let banner = banner();
        let help = help(Lang::En);
        for command in COMMANDS {
            assert!(
                banner.contains(&format!("/{}", command.name)),
                "banner is missing /{}: {banner}",
                command.name
            );
            assert!(
                help.contains(&command.usage()),
                "help is missing {}: {help}",
                command.usage()
            );
            assert!(is_known(command.name), "{} must be known", command.name);
        }
        // And nothing else sneaks in: one slash-name per command plus "exit".
        assert_eq!(banner.matches('/').count(), COMMANDS.len());
        assert_eq!(help.lines().count(), COMMANDS.len());
    }

    /// The banner wraps instead of clipping: a narrow column still shows every
    /// command, and no line runs past the width it was given.
    #[test]
    fn the_banner_wraps_to_the_width_it_is_given() {
        for width in [24usize, 32, 40, 60] {
            let lines = banner_lines(width);
            let joined = lines.join(" ");
            for command in COMMANDS {
                assert!(
                    joined.contains(&format!("/{}", command.name)),
                    "width {width} lost /{}: {lines:?}",
                    command.name
                );
            }
            for line in &lines {
                assert!(
                    line.chars().count() <= width.max(8),
                    "width {width}: {line:?} is {} wide",
                    line.chars().count()
                );
            }
        }
    }

    /// The list is written twice, and `/lang` is on it: a command that changes the
    /// language has to be advertised in the language it is about to leave, or the
    /// reader who does not read English never finds it.
    #[test]
    fn the_help_page_speaks_the_language_it_was_asked_for() {
        let english = help(Lang::En);
        let vietnamese = help(Lang::Vi);
        assert!(english.contains("/lang"), "{english}");
        assert!(vietnamese.contains("/lang"), "{vietnamese}");
        assert!(english.contains("show or change the interface language"));
        assert!(vietnamese.contains("xem hoặc đổi ngôn ngữ giao diện"));
        assert_ne!(english, vietnamese, "the two pages are both written");
        assert_eq!(english.lines().count(), vietnamese.lines().count());
    }

    /// `exit` is the one accepted synonym, and it is not advertised twice.
    #[test]
    fn exit_is_a_synonym_that_is_not_listed_twice() {
        assert!(is_known("exit"));
        assert!(!banner().contains("/exit"));
        assert!(!is_known("nonsense"));
    }
}
