//! The words the binary itself says, in the two languages the interface speaks.
//!
//! The surface has its own table ([`aivora_tui::lang`]) because the TUI crate
//! depends on no other crate in the workspace and must not learn the config
//! crate's vocabulary. The binary is the seam: it is the one place that reads the
//! config file, so it is the one place that turns `language = "vi"` into a
//! [`Lang`], and everything below hangs off that single read.
//!
//! The tables are grouped by the thing that prints them — the wizard, the
//! updater, the uninstaller, the slash commands both surfaces share — and each
//! entry is a pair rather than two functions, for the same reason the surface's
//! are: a sentence written in one language only cannot be written by accident.

use aivora_tui::Lang;

/// The language a config file asks for.
///
/// The one conversion in the program: the config crate spells the choice its own
/// way because it must survive a file, and the surface spells it its own way
/// because it must draw it. Both are two variants of the same two things, and
/// this is where they meet.
pub(crate) fn of(language: aivora_config::Language) -> Lang {
    match language {
        aivora_config::Language::En => Lang::En,
        aivora_config::Language::Vi => Lang::Vi,
    }
}

/// The language this run speaks, read from a config that was already loaded.
pub(crate) fn lang_of(cfg: &aivora_config::AivoraConfig) -> Lang {
    of(cfg.language())
}

/// The answer `/lang` prints, and what it did.
///
/// The command is answered in the language it is asking about the moment the
/// word is known: a reader who typed `/lang vi` reads the confirmation in
/// Vietnamese, and a reader who typed `/lang` alone reads where they are.
pub(crate) mod lang_cmd {
    use super::Lang;

    /// What `/lang` with no argument says, given the language in force.
    pub(crate) fn current(lang: Lang) -> String {
        match lang {
            Lang::En => "language: en (English) — `/lang vi` switches to Vietnamese".to_string(),
            Lang::Vi => "ngôn ngữ: vi (Tiếng Việt) — `/lang en` chuyển sang tiếng Anh".to_string(),
        }
    }

    /// What `/lang <word>` says once the choice is written down.
    pub(crate) fn changed(lang: Lang) -> String {
        match lang {
            Lang::En => "language: en — saved to the config file".to_string(),
            Lang::Vi => "ngôn ngữ: vi — đã lưu vào config".to_string(),
        }
    }

    /// What `/lang <word>` says when the choice could not be written down.
    pub(crate) fn write_failed(lang: Lang, error: &str) -> String {
        match lang {
            Lang::En => format!("language: kept as it was — could not write the config: {error}"),
            Lang::Vi => format!("ngôn ngữ: giữ nguyên — chưa ghi được config: {error}"),
        }
    }

    /// What `/lang <word>` says for a word that is not a language.
    pub(crate) fn unknown(word: &str, lang: Lang) -> String {
        match lang {
            Lang::En => format!("`{word}` is not a language — try `/lang en` or `/lang vi`"),
            Lang::Vi => {
                format!("`{word}` không phải một ngôn ngữ — thử `/lang en` hoặc `/lang vi`")
            }
        }
    }
}

/// The first-run wizard.
pub(crate) mod setup {
    use super::Lang;
    use crate::cli::VERSION;

    /// The one question that has to be readable before any language is chosen,
    /// so it asks in both at once.
    pub(crate) const LANGUAGE: &str = "1/7 Language / Ngôn ngữ — [en/vi, Enter = en]: ";

    pub(crate) const INTRO: &str =
        "Seven steps; where a question shows a value in brackets, Enter takes it.";
    pub(crate) const INTRO_VI: &str =
        "Bảy bước; câu hỏi nào có giá trị trong ngoặc thì Enter là dùng giá trị đó.";

    pub(crate) mod preset {
        use super::Lang;

        /// The one row whose label is words rather than a product's name.
        pub(crate) fn local_label(lang: Lang) -> &'static str {
            match lang {
                Lang::En => "Local machine",
                Lang::Vi => "Máy cục bộ",
            }
        }

        /// One line saying what the row is, in the order [`PRESETS`] lists them:
        /// the same four rows the wizard offers, and nothing else can be asked
        /// for.
        pub(crate) fn note(lang: Lang, index: usize) -> &'static str {
            const EN: [&str; 4] = [
                "DeepSeek's endpoint, key required",
                "the big public endpoint, key required",
                "a gateway over many model vendors, key required",
                "a local endpoint, no key needed",
            ];
            const VI: [&str; 4] = [
                "endpoint của DeepSeek, cần key",
                "endpoint công khai lớn, cần key",
                "cổng tổng hợp nhiều nhà cung cấp model, cần key",
                "endpoint local, không cần key",
            ];
            let table = match lang {
                Lang::En => &EN,
                Lang::Vi => &VI,
            };
            table.get(index).copied().unwrap_or_default()
        }
    }

    pub(crate) fn heading(lang: Lang) -> String {
        match lang {
            Lang::En => format!("\naivora-code {} — first-time setup", VERSION),
            Lang::Vi => format!("\naivora-code {} — cấu hình lần đầu", VERSION),
        }
    }

    pub(crate) fn intro(lang: Lang) -> &'static str {
        match lang {
            Lang::En => INTRO,
            Lang::Vi => INTRO_VI,
        }
    }

    pub(crate) fn ask_providers(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "2/7 which provider:",
            Lang::Vi => "2/7 chọn nhà cung cấp:",
        }
    }

    pub(crate) fn custom_row(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Custom OpenAI-compatible — type a base url",
            Lang::Vi => "Custom OpenAI-compatible — tự nhập base url",
        }
    }

    pub(crate) fn choose_number(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "choose [1-{last}, Enter = 1]: ",
            Lang::Vi => "chọn [1-{last}, Enter = 1]: ",
        }
    }

    pub(crate) fn out_of_range(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "choose a number from 1 to {last}",
            Lang::Vi => "chọn một số từ 1 đến {last}",
        }
    }

    pub(crate) fn base_url(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "3/7 base url (OpenAI-compatible, e.g. https://api.example.com/v1): ",
            Lang::Vi => "3/7 base url (OpenAI-compatible, ví dụ https://api.example.com/v1): ",
        }
    }

    pub(crate) fn base_url_default(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "3/7 base url [Enter = {default}]: ",
            Lang::Vi => "3/7 base url [Enter = {default}]: ",
        }
    }

    pub(crate) fn url_needed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "a base url is required: the endpoint is the one thing that cannot be guessed"
            }
            Lang::Vi => "cần một base url: endpoint là thứ duy nhất không đoán được",
        }
    }

    pub(crate) fn url_scheme(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "a base url has to start with http:// or https://",
            Lang::Vi => "base url phải bắt đầu bằng http:// hoặc https://",
        }
    }

    pub(crate) fn key_heading(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "\n4/7 API key",
            Lang::Vi => "\n4/7 API key",
        }
    }

    pub(crate) fn key_optional(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "a local endpoint needs no key: leaving both empty is fine.",
            Lang::Vi => "endpoint local không cần key: bỏ trống cả hai là được.",
        }
    }

    pub(crate) fn key_choice(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "  (a) name an environment variable, or (b) write the key into the config? [a/b, Enter = a]: "
            }
            Lang::Vi => {
                "  (a) ghi tên biến môi trường, hay (b) ghi thẳng key vào config? [a/b, Enter = a]: "
            }
        }
    }

    pub(crate) fn key_env_name(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  environment variable name [Enter = AIVORA_API_KEY]: ",
            Lang::Vi => "  tên biến môi trường [Enter = AIVORA_API_KEY]: ",
        }
    }

    pub(crate) fn key_env_shape(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "  a variable name holds letters, digits and underscores only and does not start \
                 with a digit — if you just pasted a key here, choose (b)"
            }
            Lang::Vi => {
                "  một tên biến chỉ gồm chữ, số và dấu gạch dưới và không bắt đầu bằng \
                 số — nếu vừa dán key vào đây thì chọn (b)"
            }
        }
    }

    pub(crate) fn key_env_unset(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  the variable {name} is not set in this environment",
            Lang::Vi => "  biến {name} chưa được đặt trong môi trường này",
        }
    }

    pub(crate) fn key_paste_once(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  paste a key for this run only (not written to the file, Enter = skip): ",
            Lang::Vi => "  dán key để dùng cho lần chạy này (không ghi vào file, Enter = bỏ qua): ",
        }
    }

    pub(crate) fn key_paste(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  paste the API key (the characters are not shown): ",
            Lang::Vi => "  dán API key (không hiện ký tự): ",
        }
    }

    pub(crate) fn key_needed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  a key is required: this endpoint answers 401 without one",
            Lang::Vi => "  cần một key: endpoint này sẽ trả 401 nếu không có",
        }
    }

    pub(crate) fn key_choice_shape(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  choose a or b",
            Lang::Vi => "  chọn a hoặc b",
        }
    }

    pub(crate) fn ask_models(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "5/7 ask /models for the list of models? [Y/n]: ",
            Lang::Vi => "5/7 hỏi /models để lấy danh sách model? [Y/n]: ",
        }
    }

    pub(crate) fn no_base_url(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "no base url yet: there is nowhere to ask /models",
            Lang::Vi => "chưa có base url: không biết hỏi /models ở đâu",
        }
    }

    pub(crate) fn asking(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "asking {base_url} ...",
            Lang::Vi => "đang hỏi {base_url} ...",
        }
    }

    pub(crate) fn skipped_listing(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "skipped /models: type the model id",
            Lang::Vi => "đã bỏ qua /models: gõ tay mã model",
        }
    }

    pub(crate) fn empty_listing(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "the endpoint lists no model: type the model id",
            Lang::Vi => "endpoint không liệt kê model nào: gõ tay mã model",
        }
    }

    pub(crate) fn type_model_id(lang: Lang) -> &'static str {
        match lang {
            Lang::En => " — type the model id",
            Lang::Vi => " — gõ tay mã model",
        }
    }

    pub(crate) fn model_prompt(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  model id (a number in the list, or the id): ",
            Lang::Vi => "  mã model (số trong danh sách, hoặc id): ",
        }
    }

    pub(crate) fn model_needed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  a model id is required: a run without one has nothing to send",
            Lang::Vi => "  cần một mã model: chạy không có model thì không có gì để gửi",
        }
    }

    pub(crate) fn context_prompt(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "6/7 context window, e.g. 128k (Enter = the system default): ",
            Lang::Vi => "6/7 context window, ví dụ 128k (Enter = mặc định của hệ thống): ",
        }
    }

    pub(crate) fn context_prompt_stated(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "6/7 context window, e.g. 128k (Enter = the system default; the endpoint states \
                 {window}): "
            }
            Lang::Vi => {
                "6/7 context window, ví dụ 128k (Enter = mặc định của hệ thống; endpoint báo \
                 {window}): "
            }
        }
    }

    pub(crate) fn output_prompt(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "6/7 most tokens one answer may hold, e.g. 8k (Enter = the endpoint decides): "
            }
            Lang::Vi => "6/7 số token trả ra tối đa, ví dụ 8k (Enter = để endpoint tự quyết): ",
        }
    }

    /// Step 7, which is the one question here about the program rather than about
    /// the endpoint: whether it keeps itself current.
    ///
    /// The default is `Y`, because that is what a file with no key means and the
    /// two have to agree — an Enter that wrote the opposite of the default would be
    /// the wizard changing a setting the reader never saw.
    pub(crate) fn auto_update_prompt(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "7/7 keep aivora up to date in the background? [Y/n]: ",
            Lang::Vi => "7/7 để aivora tự cập nhật trong nền? [Y/n]: ",
        }
    }

    /// What saying no means, said before the question rather than after it: the
    /// two answers are both reasonable, and the difference between them is the work
    /// one of them leaves with the reader.
    pub(crate) fn auto_update_note(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "  yes: a new release is installed in the background, and the next start runs it.\n  \
                 no: nothing is downloaded; a start tells you a release is out and you run \
                 `aivora update` yourself."
            }
            Lang::Vi => {
                "  có: bản mới được tự cài trong nền, lần chạy sau dùng bản mới.\n  \
                 không: không tải gì cả; khi có bản mới, lúc mở app sẽ báo và bạn tự chạy \
                 `aivora update`."
            }
        }
    }

    pub(crate) fn yes_or_no(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  answer y or n",
            Lang::Vi => "  trả lời y hoặc n",
        }
    }

    pub(crate) fn saved(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "saved profile `{id}` (model {model}) into {path} — the next run uses it",
            Lang::Vi => "đã lưu profile `{id}` (model {model}) vào {path} — lần chạy sau dùng luôn profile này",
        }
    }

    pub(crate) fn refused_print(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "setup is a wizard on a terminal and does not run with --print: run `aivora setup` \
                 on its own, then use --print"
            }
            Lang::Vi => {
                "setup là một wizard trên terminal và không chạy cùng --print: chạy `aivora setup` \
                 riêng, rồi dùng --print sau đó"
            }
        }
    }

    pub(crate) fn refused_redirected(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "setup needs a terminal: stdin or stdout is redirected. Run `aivora setup` in a \
                 terminal, or write [providers.<id>] into {path} yourself"
            }
            Lang::Vi => {
                "setup cần một terminal: stdin hoặc stdout đang được chuyển hướng. Chạy `aivora \
                 setup` trong terminal, hoặc viết thẳng [providers.<id>] vào {path}"
            }
        }
    }

    pub(crate) fn end_of_input(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "setup: out of input (stdin is closed)",
            Lang::Vi => "setup: hết dữ liệu nhập (stdin đã đóng)",
        }
    }

    pub(crate) fn cancelled(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "setup cancelled",
            Lang::Vi => "setup đã bị huỷ",
        }
    }

    pub(crate) fn no_raw_mode(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "warning: could not hide what is typed: the key will show on screen",
            Lang::Vi => "warning: không bật được chế độ ẩn ký tự: key sẽ hiện trên màn hình",
        }
    }
}

/// `aivora update`, and the release the run started from.
pub(crate) mod update {
    use super::Lang;

    pub(crate) fn available(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "aivora {version} · {} is out — run `aivora update` to upgrade",
            Lang::Vi => "aivora {version} · có bản mới {} — chạy `aivora update` để cập nhật",
        }
    }

    pub(crate) fn current(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "aivora {version} · already the newest release ({tag})",
            Lang::Vi => "aivora {version} · đã là bản mới nhất ({tag})",
        }
    }

    pub(crate) fn missing_archive(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "release {} has no {archive} — download it by hand from {url}",
            Lang::Vi => "bản {} không có {archive} — tải tay từ {url}",
        }
    }

    pub(crate) fn missing_sums(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "release {} has no {sums} — nothing to check against, so nothing is installed"
            }
            Lang::Vi => "bản {} không có {sums} — không có gì để đối chiếu, nên không cài",
        }
    }

    pub(crate) fn no_sums_line(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{sums} has no line for {archive} — not installing",
            Lang::Vi => "{sums} không có dòng nào cho {archive} — không cài",
        }
    }

    pub(crate) fn downloading(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "downloading {tag} …",
            Lang::Vi => "đang tải {tag} …",
        }
    }

    pub(crate) fn mismatch(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{archive} does not match {sums} — keeping the running build",
            Lang::Vi => "{archive} không khớp {sums} — giữ nguyên bản đang chạy",
        }
    }

    pub(crate) fn no_executable(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{archive} holds no executable",
            Lang::Vi => "{archive} không có một tệp thực thi",
        }
    }

    pub(crate) fn installed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "updated to {} — reopen aivora to use the new build",
            Lang::Vi => "đã cập nhật lên {} — mở lại aivora để dùng bản mới",
        }
    }

    pub(crate) fn failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not update {path}: {error}",
            Lang::Vi => "chưa cập nhật được {path}: {error}",
        }
    }

    pub(crate) fn read_only(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "this directory is not writable — run again as an account that may write it, or \
                 reinstall with the installer (setup .exe) or scripts/install.ps1, both of which \
                 install into %LOCALAPPDATA%\\Aivora\\bin"
            }
            Lang::Vi => {
                "thư mục này không cho ghi — chạy lại bằng một tài khoản có quyền, \
                 hoặc cài lại bằng trình cài đặt (setup .exe) hay scripts/install.ps1, \
                 cả hai đều cài vào %LOCALAPPDATA%\\Aivora\\bin"
            }
        }
    }

    /// The one hint an installation that waits to be asked is worth: the release,
    /// and the command that installs it.
    ///
    /// Short enough for the box beside the banner — two rows of it — because a
    /// sentence that has to wrap four times is a paragraph in a frame, and the
    /// reader learns what to type from the first row they read.
    pub(crate) fn newer_ready(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{} is out. Install it with aivora update.",
            Lang::Vi => "Đã có bản mới {}. Cài bằng aivora update.",
        }
    }

    /// The one line an installation that keeps itself current says about it, ever.
    ///
    /// Short, and about the reader's two ways out rather than about the mechanism:
    /// the last paragraph of the wizard hands them the choice, and this is the
    /// sentence for the readers who never saw the wizard — an installation configured
    /// by hand, or one configured before the question existed. The row in `/settings`
    /// is the whole answer for a reader in the interface, and the variable is what a
    /// machine that may not reach the network at all sets; both are named because
    /// they answer different machines.
    ///
    /// It has to fit the box beside the banner — three rows of it — so it names the
    /// two ways out and nothing else: what the check does and where it installs is
    /// the manual's business, and a sentence long enough to need a fourth row is the
    /// paragraph this notice used to be.
    pub(crate) fn auto_update_enabled(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "Auto-update is on. Turn it off in /settings, or with AIVORA_NO_UPDATE_CHECK=1."
            }
            Lang::Vi => {
                "Tự cập nhật đang bật. Muốn tắt, mở /settings, hoặc đặt AIVORA_NO_UPDATE_CHECK=1."
            }
        }
    }
}

/// `aivora uninstall`.
pub(crate) mod uninstall {
    use super::Lang;

    pub(crate) fn heading(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Uninstall Aivora Code",
            Lang::Vi => "Gỡ cài đặt Aivora Code",
        }
    }

    pub(crate) fn program(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  program: {}",
            Lang::Vi => "  chương trình: {}",
        }
    }

    pub(crate) fn install_dir(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  install directory: {}",
            Lang::Vi => "  thư mục cài đặt: {}",
        }
    }

    pub(crate) fn user_data(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "  user data: {} ({})",
            Lang::Vi => "  dữ liệu người dùng: {} ({})",
        }
    }

    pub(crate) fn purged(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "deleted, because --purge was given",
            Lang::Vi => "xoá luôn, vì có --purge",
        }
    }

    pub(crate) fn kept(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "kept; add --purge to delete it",
            Lang::Vi => "giữ nguyên; thêm --purge để xoá",
        }
    }

    pub(crate) fn continue_prompt(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Continue? [y/N] ",
            Lang::Vi => "Tiếp tục? [y/N] ",
        }
    }

    pub(crate) fn cancelled(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "cancelled: nothing was deleted",
            Lang::Vi => "đã huỷ: không xoá gì",
        }
    }

    pub(crate) fn refused_no_terminal(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "uninstall cannot ask because stdin is not a terminal: add --yes to run without \
                 questions"
            }
            Lang::Vi => {
                "uninstall không hỏi được vì stdin không phải terminal: thêm --yes để chạy không hỏi"
            }
        }
    }

    pub(crate) fn opening_uninstaller(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "opening the uninstaller: {}",
            Lang::Vi => "mở trình gỡ cài đặt: {}",
        }
    }

    pub(crate) fn will_delete(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "will delete {} and {} once this process exits",
            Lang::Vi => "sẽ xoá {} và {} sau khi tiến trình này thoát",
        }
    }

    pub(crate) fn deleted(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "deleted {}",
            Lang::Vi => "đã xoá {}",
        }
    }

    pub(crate) fn nothing_to_delete(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{} has nothing to delete",
            Lang::Vi => "{} không có gì để xoá",
        }
    }

    pub(crate) fn kept_dir(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "kept {}",
            Lang::Vi => "giữ lại {}",
        }
    }

    pub(crate) fn failed_delete(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not delete {} ({})",
            Lang::Vi => "chưa xoá được {} ({})",
        }
    }

    pub(crate) fn done(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "done. Open a new terminal to see the changed Path.",
            Lang::Vi => "xong. Mở terminal mới để thấy Path đã đổi.",
        }
    }

    pub(crate) fn path_unset(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Path: the user's own Path has no value",
            Lang::Vi => "Path: chưa có giá trị Path cho riêng người dùng",
        }
    }

    pub(crate) fn path_unreadable(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Path: unreadable, so it was left alone ({})",
            Lang::Vi => "Path: không đọc được nên chưa gỡ ({})",
        }
    }

    pub(crate) fn path_absent(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Path: {} is not on it",
            Lang::Vi => "Path: {} không có trên Path",
        }
    }

    pub(crate) fn path_removed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Path: removed {}",
            Lang::Vi => "Path: đã gỡ {}",
        }
    }

    pub(crate) fn path_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Path: could not remove {} ({})",
            Lang::Vi => "Path: chưa gỡ được {} ({})",
        }
    }
}

/// The `/models` fetch both surfaces make: the panel's `Ctrl+F` and the wizard's
/// step 5 walk the same two URLs with the same ceiling, so they say the same
/// thing when it fails.
pub(crate) mod listing {
    use super::Lang;

    pub(crate) fn no_base_url(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "no base url yet: fill the base url cell and press Ctrl+F again",
            Lang::Vi => "chưa có base url: điền ô base url rồi bấm Ctrl+F lần nữa",
        }
    }

    pub(crate) fn timeout(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "loading /models did not finish within {seconds}s: the endpoint did not answer"
            }
            Lang::Vi => "tải /models quá {seconds}s không xong: endpoint không trả lời",
        }
    }

    pub(crate) fn no_models(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "the endpoint lists no model",
            Lang::Vi => "endpoint không liệt kê model nào",
        }
    }

    pub(crate) fn http_status(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{url} answered HTTP {status}",
            Lang::Vi => "{url} trả về HTTP {status}",
        }
    }

    pub(crate) fn failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not load /models — {refusals}",
            Lang::Vi => "không tải được /models — {refusals}",
        }
    }

    pub(crate) fn body_not_json(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "the body is not JSON: {error}",
            Lang::Vi => "body không phải JSON: {error}",
        }
    }

    pub(crate) fn not_a_listing(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "the JSON holds no data array: it is not a /models listing",
            Lang::Vi => "JSON không có mảng data: không phải một /models listing",
        }
    }
}

/// The one line each `/model` answer prints back into the dock.
///
/// Every entry here is a note a reader reads *inside* the dock, so a note left in
/// the language the run started in would be the one Vietnamese sentence on an
/// English screen. What names a config value — `thinking`, `ctx`, `api_key` —
/// stays as it is: it is the word the file holds.
pub(crate) mod model_cmd {
    use super::Lang;

    // The window cell.
    pub(crate) fn no_override(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "no override",
            Lang::Vi => "bỏ override",
        }
    }

    /// What `ctx <profile>: <window>` adds when the row is not the one running.
    pub(crate) fn ctx_other_profile(lang: Lang) -> &'static str {
        match lang {
            Lang::En => " · used when this profile runs",
            Lang::Vi => " · dùng khi chọn profile này",
        }
    }

    // Adding a profile from the form.
    pub(crate) fn added(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "added {id}: {model}{key_note}",
            Lang::Vi => "đã thêm {id}: {model}{key_note}",
        }
    }

    // Deleting one.
    pub(crate) fn deleted(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "deleted {id}",
            Lang::Vi => "đã xoá {id}",
        }
    }

    pub(crate) fn deleted_running(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "deleted {id} · this session still runs {model}",
            Lang::Vi => "đã xoá {id} · phiên này vẫn chạy {model}",
        }
    }

    pub(crate) fn delete_refused_running(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "cannot delete {id}: it is the only model running",
            Lang::Vi => "không xoá được {id}: đây là model duy nhất đang chạy",
        }
    }

    pub(crate) fn delete_refused_only(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "cannot delete {id}: it is the only model in the config",
            Lang::Vi => "không xoá được {id}: đây là model duy nhất trong config",
        }
    }

    // Applying a profile to the session.
    pub(crate) fn no_profile(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "no profile {id} in the config",
            Lang::Vi => "không có profile {id} trong config",
        }
    }

    pub(crate) fn unreadable_profile(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not read profile {id} in the config",
            Lang::Vi => "không đọc được profile {id} trong config",
        }
    }

    pub(crate) fn applied_saved(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{id}: {model} · thinking {thinking} · saved into {path}",
            Lang::Vi => "{id}: {model} · thinking {thinking} · đã lưu vào {path}",
        }
    }

    pub(crate) fn applied_session(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{id}: {model} · thinking {thinking} · this session only",
            Lang::Vi => "{id}: {model} · thinking {thinking} · chỉ phiên này",
        }
    }

    pub(crate) fn saved_turn_running(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{id}: saved into {path} · the running turn keeps the old model",
            Lang::Vi => "{id}: đã lưu vào {path} · lượt đang chạy giữ model cũ",
        }
    }

    pub(crate) fn turn_running(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{id}: a turn is running, so the model was not changed",
            Lang::Vi => "{id}: lượt đang chạy nên chưa đổi được model",
        }
    }

    pub(crate) fn running_write_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "running {id}, but the config could not be written: {error}",
            Lang::Vi => "đang chạy {id}, nhưng chưa ghi được config: {error}",
        }
    }

    pub(crate) fn not_changed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "not changed: {error}",
            Lang::Vi => "chưa đổi được: {error}",
        }
    }

    // Editing a profile in the form.
    pub(crate) fn edited(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "edited {id}: {model} · thinking {thinking}{key_note}",
            Lang::Vi => "đã sửa {id}: {model} · thinking {thinking}{key_note}",
        }
    }

    pub(crate) fn renamed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "renamed {original} to {id}: {model}{key_note}",
            Lang::Vi => "đã đổi tên {original} thành {id}: {model}{key_note}",
        }
    }

    // Resolving the endpoint a profile sends to.
    pub(crate) fn this_profile(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "this profile",
            Lang::Vi => "profile này",
        }
    }

    pub(crate) fn profile_named(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "profile {id}",
            Lang::Vi => "profile {id}",
        }
    }

    pub(crate) fn no_base_url(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{which} has no base url: fill the base url cell and apply again",
            Lang::Vi => "{which} chưa có base url: điền ô base url rồi áp dụng lại",
        }
    }

    pub(crate) fn key_unusable(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "cannot use {which}: {error}",
            Lang::Vi => "chưa dùng được {which}: {error}",
        }
    }

    // The key cell of the form.
    pub(crate) fn key_field_refused(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "{value} is not usable: this cell takes an environment variable name — letters,                  digits and underscores, not starting with a digit — or an API key pasted in;                  leave it empty if the endpoint needs no key"
            }
            Lang::Vi => {
                "{value} không dùng được: ô này nhận tên biến môi trường — chữ, số và dấu gạch dưới,                  không bắt đầu bằng số — hoặc một API key dán thẳng vào; bỏ trống nếu endpoint không cần                  key"
            }
        }
    }

    pub(crate) fn key_written(lang: Lang) -> &'static str {
        match lang {
            Lang::En => " · the key was written into api_key",
            Lang::Vi => " · key đã lưu vào api_key",
        }
    }

    /// A model id as a note spells it: an empty one is the endpoint's choice, not
    /// a gap in the sentence.
    pub(crate) fn endpoint_decides(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "(the endpoint decides)",
            Lang::Vi => "(endpoint chọn)",
        }
    }

    pub(crate) fn re_read_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not re-read the config: {error}",
            Lang::Vi => "chưa đọc lại được config: {error}",
        }
    }
}

/// The one line the `/skills` dock prints back after a switch.
pub(crate) mod skills_cmd {
    use super::Lang;

    /// The word a switch writes about itself: English in the first place,
    /// Vietnamese in the second.
    pub(crate) fn word(lang: Lang, on: bool) -> &'static str {
        match (lang, on) {
            (Lang::En, true) => "on",
            (Lang::En, false) => "off",
            (Lang::Vi, true) => "bật",
            (Lang::Vi, false) => "tắt",
        }
    }

    /// `saved into <file>`, or `kept for this session`.
    pub(crate) fn saved(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{name}: {word} · saved into {path}",
            Lang::Vi => "{name}: {word} · đã lưu vào {path}",
        }
    }

    pub(crate) fn session_only(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{name}: {word} · this session only",
            Lang::Vi => "{name}: {word} · chỉ phiên này",
        }
    }

    pub(crate) fn refused(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not write {name}: {error}",
            Lang::Vi => "chưa ghi được {name}: {error}",
        }
    }
}

/// The one line the `/mcp` dock prints back, and how a server's row reads.
pub(crate) mod mcp_cmd {
    use super::Lang;

    pub(crate) fn word(lang: Lang, on: bool) -> &'static str {
        match (lang, on) {
            (Lang::En, true) => "on",
            (Lang::En, false) => "off",
            (Lang::Vi, true) => "bật",
            (Lang::Vi, false) => "tắt",
        }
    }

    pub(crate) fn switched(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{id}: {word} · this session only",
            Lang::Vi => "{id}: {word} · chỉ phiên này",
        }
    }

    pub(crate) fn switch_refused(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not turn {id} {word}: {error}",
            Lang::Vi => "chưa {word} được {id}: {error}",
        }
    }

    pub(crate) fn queued(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{waiting} servers queued — the config is written when the turn is done",
            Lang::Vi => "xếp hàng {waiting} server — sẽ ghi config khi lượt xong",
        }
    }

    pub(crate) fn reloaded(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{id}: reloaded",
            Lang::Vi => "{id}: đã nạp lại",
        }
    }

    pub(crate) fn reload_refused(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not reload {id}: {error}",
            Lang::Vi => "chưa nạp lại được {id}: {error}",
        }
    }

    pub(crate) fn write_refused(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not write {id}: {error}",
            Lang::Vi => "chưa ghi được {id}: {error}",
        }
    }

    pub(crate) fn saved(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "saved into {path}",
            Lang::Vi => "đã lưu vào {path}",
        }
    }

    pub(crate) fn switch_write_refused(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not turn {word} {id}: {error}",
            Lang::Vi => "chưa {word} được {id}: {error}",
        }
    }

    pub(crate) fn tools_applied(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{line} · the tools apply when the turn is done",
            Lang::Vi => "{line} · tool áp khi lượt xong",
        }
    }
}

/// The CLI's own refusals, for a command that needs a table nobody wrote.
pub(crate) mod mcp {
    use super::Lang;

    pub(crate) fn no_servers_declared(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "the config declares no MCP server",
            Lang::Vi => "config không khai báo server MCP nào",
        }
    }
}

/// What the binary says about a plan the agent offered.
///
/// The plan itself, its steps and the three answers are drawn by the surface,
/// whose words live in its own table for the reason the module note gives; what
/// is here is the two lines the binary says on its own — an answer that arrived
/// when there was nothing to answer, and a plan the reader dropped.
pub(crate) mod plan {
    use super::Lang;

    /// The answer came while a turn held the agent: the plan belongs to a turn
    /// that has already ended, and a second turn cannot be opened under the
    /// first.
    pub(crate) fn busy(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "a turn is running, so the plan cannot be answered until it ends — answer then."
            }
            Lang::Vi => "lượt đang chạy nên chưa trả lời được kế hoạch — trả lời khi lượt xong.",
        }
    }

    /// The plan was dropped: nothing ran, and the posture the session was in
    /// stays where it is.
    pub(crate) fn cancelled(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "plan dropped — nothing was run, and the mode is unchanged.",
            Lang::Vi => "đã bỏ kế hoạch — không chạy gì, và chế độ giữ nguyên.",
        }
    }
}

/// The lines a turn's own bookkeeping says when it cannot finish.
pub(crate) mod report {
    use super::Lang;

    pub(crate) fn tokens_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not add up the tokens of session {session}: {error}",
            Lang::Vi => "Không cộng được token của phiên {session}: {error}",
        }
    }

    pub(crate) fn branch_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not record the branch of session {session}: {error}",
            Lang::Vi => "Không ghi được nhánh của phiên {session}: {error}",
        }
    }
}

/// The Sessions page, as the binary words it: the notices a read, a write or a
/// switch leaves, the note a long conversation starts with, and the labels of
/// the facts the preview column prints.
///
/// The page itself is the surface's, and so are the words it says back when it
/// refuses a key; what is here is everything the page cannot know, because it
/// reads no store and holds no config — the error a store answered with, and the
/// labels of the data the binary hands over.
pub(crate) mod page {
    use super::Lang;

    /// One of the facts the preview column prints about a session.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Fact {
        First,
        Folder,
        Branch,
        Model,
        Tokens,
        Id,
    }

    /// The label in front of one fact.
    pub(crate) fn fact(lang: Lang, which: Fact) -> &'static str {
        let (en, vi) = match which {
            Fact::First => ("First", "Bắt đầu"),
            Fact::Folder => ("Folder", "Thư mục"),
            Fact::Branch => ("Branch", "Nhánh"),
            Fact::Model => ("Model", "Model"),
            Fact::Tokens => ("Tokens", "Token"),
            Fact::Id => ("Id", "Mã"),
        };
        match lang {
            Lang::En => en,
            Lang::Vi => vi,
        }
    }

    /// A session's token counts, in the one line the preview has room for.
    pub(crate) fn tokens(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "{input} in · {output} out",
            Lang::Vi => "{input} vào · {output} ra",
        }
    }

    /// What an open says when it has to wait for the turn in flight.
    pub(crate) fn wait_for_turn(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "The switch waits for the running turn to finish.",
            Lang::Vi => "Chờ lượt đang chạy xong rồi mới chuyển phiên được.",
        }
    }

    /// What it says when another Aivora process holds the session's lease.
    pub(crate) fn held_elsewhere(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "This session is open in another Aivora process.",
            Lang::Vi => "Phiên này đang mở ở tiến trình Aivora khác.",
        }
    }

    /// The first line of a conversation the preview could only carry the end of.
    pub(crate) fn older_messages(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "… {hidden} older messages are not shown here",
            Lang::Vi => "… {hidden} tin nhắn cũ hơn không hiện ở đây",
        }
    }

    /// The conversation of a session the store would not hand over.
    pub(crate) fn conversation_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not read the conversation of session {id}: {error}",
            Lang::Vi => "Không đọc được hội thoại của phiên {id}: {error}",
        }
    }

    /// The list, when the store would not answer at all.
    pub(crate) fn list_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not read the list of sessions: {error}",
            Lang::Vi => "Không đọc được danh sách phiên: {error}",
        }
    }

    /// A preview for a session the store does not hold.
    pub(crate) fn session_missing(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "there is no session {id}.",
            Lang::Vi => "Không tìm thấy phiên {id}.",
        }
    }

    /// A session the store has but would not read.
    pub(crate) fn session_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not read session {id}: {error}",
            Lang::Vi => "Không đọc được phiên {id}: {error}",
        }
    }

    /// Marking the session the page switched to as read: a line, not a failure.
    pub(crate) fn mark_read_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not mark session {id} read: {error}",
            Lang::Vi => "Không đánh dấu đã đọc được phiên {id}: {error}",
        }
    }

    /// The subject of an archive that the store refused, before its own words.
    pub(crate) fn archive_refused(lang: Lang, archived: bool) -> &'static str {
        match (lang, archived) {
            (Lang::En, true) => "could not archive session {id}",
            (Lang::En, false) => "could not unarchive session {id}",
            (Lang::Vi, true) => "Không lưu trữ được phiên {id}",
            (Lang::Vi, false) => "Không bỏ lưu trữ được phiên {id}",
        }
    }

    /// The same for a rename.
    pub(crate) fn rename_refused(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not rename session {id}",
            Lang::Vi => "Không đổi tên được phiên {id}",
        }
    }

    /// The same for the read bit, in both directions.
    pub(crate) fn read_refused(lang: Lang, read: bool) -> &'static str {
        match (lang, read) {
            (Lang::En, true) => "could not mark session {id} read",
            (Lang::En, false) => "could not mark session {id} unread",
            (Lang::Vi, true) => "Không đánh dấu đã đọc được phiên {id}",
            (Lang::Vi, false) => "Không đánh dấu chưa đọc được phiên {id}",
        }
    }

    /// A switch the setup would not make.
    pub(crate) fn open_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not take session {id}: {error}",
            Lang::Vi => "Chưa nắm được phiên {id}: {error}",
        }
    }
}

/// The lines the two surfaces share: a slash command answered, a posture changed,
/// a turn that is already running.
pub(crate) mod slash {
    use super::Lang;

    pub(crate) fn busy(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "/{name}: a turn is running, so the command cannot run yet. Type a plain message to \
                 steer it into the turn, or wait for the turn to finish."
            }
            Lang::Vi => {
                "/{name}: lượt đang chạy nên lệnh chưa chạy được. Gõ chữ thường để chèn vào lượt, \
                 hoặc đợi lượt xong."
            }
        }
    }

    pub(crate) fn context_busy(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "/context: a turn is running, so the context window cannot be counted yet — try \
                 again when the turn is done."
            }
            Lang::Vi => {
                "/context: lượt đang chạy nên chưa đếm được cửa sổ context — thử lại khi lượt xong."
            }
        }
    }

    pub(crate) fn unknown_mode(lang: Lang) -> &'static str {
        match lang {
            Lang::En => {
                "unknown mode «{word}» — choose: read-only, ask, accept-edits, full-access, plan."
            }
            Lang::Vi => {
                "không biết chế độ «{word}» — chọn: read-only, ask, accept-edits, full-access, plan."
            }
        }
    }

    /// What a posture means for the tools, in one clause.
    pub(crate) fn mode_word(lang: Lang, mode: &str) -> &'static str {
        let (en, vi) = match mode {
            "read-only" => (
                "read only, every other command is refused",
                "chỉ đọc, mọi lệnh khác bị từ chối",
            ),
            "ask" => (
                "read freely, anything else asks first",
                "đọc tự do, việc khác hỏi trước",
            ),
            "accept-edits" => (
                "read and edit files freely, everything else asks first",
                "đọc và sửa tệp tự do, còn lại hỏi trước",
            ),
            "full-access" => ("run everything without asking", "chạy mọi thứ không hỏi"),
            "plan" => (
                "read only: investigate and then propose a plan for you to approve",
                "chỉ đọc: điều tra rồi trình kế hoạch để bạn duyệt",
            ),
            _ => ("", ""),
        };
        match lang {
            Lang::En => en,
            Lang::Vi => vi,
        }
    }

    pub(crate) fn unknown_command(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "unknown command /{command} — try /help",
            Lang::Vi => "lệnh không rõ /{command} — thử /help",
        }
    }

    pub(crate) fn steered(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "↳ steered into the running turn: {input}",
            Lang::Vi => "↳ đã chèn vào lượt đang chạy: {input}",
        }
    }

    pub(crate) fn steer_failed(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "could not steer: {error}",
            Lang::Vi => "không chèn được: {error}",
        }
    }

    pub(crate) fn running_no_model(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "model: (a turn is running)",
            Lang::Vi => "model: (lượt đang chạy)",
        }
    }

    pub(crate) fn repl_greeting(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Type a task, /help for commands, /quit to exit.",
            Lang::Vi => "Gõ một việc cần làm, /help để xem lệnh, /quit để thoát.",
        }
    }

    pub(crate) fn repl_after_help(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "Type a task, or /quit to exit.",
            Lang::Vi => "Gõ một việc cần làm, hoặc /quit để thoát.",
        }
    }

    pub(crate) fn repl_no_sessions(lang: Lang) -> &'static str {
        match lang {
            Lang::En => "no sessions in this directory",
            Lang::Vi => "không có phiên nào trong thư mục này",
        }
    }
}
