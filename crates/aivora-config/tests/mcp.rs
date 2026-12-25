//! `[mcp.servers.<id>]`: what shape makes a server reachable, what a wrong table
//! is told when it is refused, and that switching one off and on again writes the
//! one key and leaves the rest of the file exactly as the user wrote it.

use aivora_config::{expand_env_placeholders, set_mcp_server_enabled, AivoraConfig, McpTransport};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-mcp-config-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_config(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("aivora.toml");
    std::fs::write(&path, text).unwrap();
    path
}

/// A config with comments, another table, and two servers — everything an edit of
/// one switch has to leave alone.
const TWO_SERVERS: &str = r#"# the file the user wrote
max_rounds = 4     # a cap, not a default

[provider]
base_url = "https://router.example/v1"
api_key_env = "AIVORA_API_KEY"
model = "some-model"

# the files server, a subprocess
[mcp.servers.files]
command = "my-mcp-files"
args = ["--root", "."]
timeout_secs = 15

[mcp.servers.files.env]
LOG_LEVEL = "warn"

# the docs server, over HTTP
[mcp.servers.docs]
url = "https://mcp.example.com/mcp"
bearer_token_env = "DOCS_MCP_TOKEN"
enabled = false

[mcp.servers.docs.headers]
"X-Workspace" = "acme"
"#;

fn load(dir: &Path, text: &str) -> AivoraConfig {
    let path = write_config(dir, text);
    AivoraConfig::load_from(dir).unwrap_or_else(|error| {
        panic!("{} should load: {error:#}", path.display());
    })
}

fn refusal(dir: &Path, text: &str) -> String {
    write_config(dir, text);
    let error = AivoraConfig::load_from(dir).expect_err("this config should be refused");
    format!("{error:#}")
}

/// A table with a `command` is a subprocess, and the fields that describe it are
/// carried through unchanged.
#[test]
fn a_stdio_server_is_read_with_its_program_arguments_and_environment() {
    let dir = temp_dir("stdio");
    let config = load(&dir, TWO_SERVERS);
    let entry = config
        .mcp_servers()
        .into_iter()
        .find(|entry| entry.id == "files")
        .expect("the files server is listed");
    let transport = entry.transport().unwrap();
    let McpTransport::Stdio { command, args, env } = transport else {
        panic!("a table with a command is a stdio server");
    };
    assert_eq!(command, "my-mcp-files");
    assert_eq!(args, vec!["--root".to_string(), ".".to_string()]);
    assert_eq!(env.get("LOG_LEVEL").map(String::as_str), Some("warn"));
    assert_eq!(entry.config.timeout_secs, Some(15));
    assert!(entry.is_enabled(), "no enabled key means on");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A table with a `url` is an endpoint, and its headers arrive as they were
/// written — the placeholders in them are filled in when a request is built, not
/// here, so the config crate never holds a filled-in value.
#[test]
fn an_http_server_is_read_with_its_headers() {
    let dir = temp_dir("http");
    let config = load(&dir, TWO_SERVERS);
    let entry = config
        .mcp_servers()
        .into_iter()
        .find(|entry| entry.id == "docs")
        .expect("the docs server is listed");
    let transport = entry.transport().unwrap();
    let McpTransport::Http {
        url,
        headers,
        bearer_token_env,
    } = transport
    else {
        panic!("a table with a url is an http server");
    };
    assert_eq!(url, "https://mcp.example.com/mcp");
    assert_eq!(headers.get("X-Workspace").map(String::as_str), Some("acme"));
    assert_eq!(bearer_token_env, "DOCS_MCP_TOKEN");
    assert!(!entry.is_enabled(), "a written enabled = false is off");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The listing is in id order and carries switched-off servers, because the panel
/// shows them and offers to turn them on.
#[test]
fn every_server_is_listed_in_id_order() {
    let dir = temp_dir("order");
    let config = load(&dir, TWO_SERVERS);
    let ids: Vec<String> = config
        .mcp_servers()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(ids, vec!["docs".to_string(), "files".to_string()]);
    assert!(config.mcp_server("files").is_some());
    assert!(config.mcp_server("nope").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A table with no way in is refused at load, and the message names the server so
/// the user knows which table to open.
#[test]
fn a_server_with_no_command_and_no_url_is_refused_by_name() {
    let dir = temp_dir("neither");
    let error = refusal(&dir, "[mcp.servers.silent]\nargs = [\"--root\", \".\"]\n");
    assert!(error.contains("\"silent\""), "{error}");
    assert!(error.contains("neither"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Both at once is a half-edited table, and guessing which half the user meant is
/// how the wrong program gets started.
#[test]
fn a_server_with_both_a_command_and_a_url_is_refused() {
    let dir = temp_dir("both");
    let error = refusal(
        &dir,
        "[mcp.servers.both]\ncommand = \"x\"\nurl = \"https://example.test/mcp\"\n",
    );
    assert!(error.contains("\"both\""), "{error}");
    assert!(error.contains("both `command` and `url`"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A `transport` word that disagrees with the table is refused, and the message
/// says which of the two to change.
#[test]
fn a_transport_word_that_disagrees_with_the_table_is_refused() {
    let dir = temp_dir("disagree");
    let error = refusal(
        &dir,
        "[mcp.servers.docs]\ntransport = \"http\"\ncommand = \"my-mcp-files\"\n",
    );
    assert!(error.contains("\"docs\""), "{error}");
    assert!(error.contains("does not match"), "{error}");
    assert!(error.contains("`transport`"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A word that is not a transport at all is refused with the three spellings that
/// are, so a typo does not have to be looked up.
#[test]
fn an_unknown_transport_word_is_refused_with_the_ones_that_exist() {
    let dir = temp_dir("word");
    let error = refusal(
        &dir,
        "[mcp.servers.docs]\ntransport = \"sse\"\nurl = \"https://example.test/mcp\"\n",
    );
    assert!(error.contains("\"sse\""), "{error}");
    assert!(error.contains("streamable-http"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A timeout of zero is refused; the documented way to say "the client's budget"
/// is to omit the key.
#[test]
fn a_timeout_of_zero_is_refused() {
    let dir = temp_dir("timeout");
    let error = refusal(
        &dir,
        "[mcp.servers.files]\ncommand = \"x\"\ntimeout_secs = 0\n",
    );
    assert!(error.contains("timeout_secs"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pasted token in `bearer_token_env` is refused without being repeated: it is a
/// secret that has just been written into a file. The rule is the shape of a name
/// — letters, digits and underscores — so anything a token has and a name cannot,
/// a hyphen included, is caught here.
#[test]
fn a_token_in_the_bearer_field_is_refused_without_being_echoed() {
    let dir = temp_dir("token");
    let error = refusal(
        &dir,
        "[mcp.servers.docs]\nurl = \"https://example.test/mcp\"\n\
         bearer_token_env = \"sk-live-abc123\"\n",
    );
    assert!(error.contains("bearer_token_env"), "{error}");
    assert!(!error.contains("abc123"), "{error}");
    assert!(error.contains("rotate"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The placeholder spelling is filled in from the environment, and a variable that
/// is not set is an error naming the variable — never a value, which could be the
/// secret the header carries.
#[test]
fn a_placeholder_is_filled_in_and_a_missing_variable_is_named() {
    let name = format!("AIVORA_MCP_TEST_HEADER_{}", std::process::id());
    let unset = format!("AIVORA_MCP_TEST_UNSET_{}", std::process::id());
    std::env::set_var(&name, "acme-42");
    std::env::remove_var(&unset);

    let expanded =
        expand_env_placeholders(&format!("w-{}{{{name}}}", "$"), "mcp server `docs` header")
            .expect("a set variable is filled in");
    assert_eq!(expanded, "w-acme-42");

    let missing = expand_env_placeholders(&format!("w-${{{unset}}}"), "mcp server `docs` header")
        .unwrap_err();
    let message = format!("{missing:#}");
    assert!(message.contains(&unset), "{message}");
    assert!(message.contains("docs"), "{message}");

    std::env::remove_var(&name);
}

/// Switching a server off writes one key, keeps every comment and every other
/// table, and switching it back on removes the statement rather than adding a
/// second one.
#[test]
fn switching_a_server_off_and_on_keeps_the_rest_of_the_file() {
    let dir = temp_dir("switch");
    let path = write_config(&dir, TWO_SERVERS);

    set_mcp_server_enabled(&path, "files", false).unwrap();
    let after_off = std::fs::read_to_string(&path).unwrap();
    assert!(
        after_off.contains("# the file the user wrote"),
        "the top comment survives: {after_off}"
    );
    assert!(
        after_off.contains("# the files server, a subprocess"),
        "the comment above the table survives: {after_off}"
    );
    assert!(
        after_off.contains("max_rounds = 4     # a cap, not a default"),
        "a comment beside another key survives: {after_off}"
    );
    assert!(after_off.contains("model = \"some-model\""), "{after_off}");
    assert!(
        after_off.contains("X-Workspace"),
        "the other server survives: {after_off}"
    );
    let reloaded = AivoraConfig::load_from(&dir).unwrap();
    assert!(!reloaded.mcp_server("files").unwrap().is_enabled());
    assert!(!reloaded.mcp_server("docs").unwrap().is_enabled());

    set_mcp_server_enabled(&path, "files", true).unwrap();
    let after_on = std::fs::read_to_string(&path).unwrap();
    assert!(
        after_on.contains("enabled = true"),
        "the switch is written where it stands: {after_on}"
    );
    let reloaded = AivoraConfig::load_from(&dir).unwrap();
    assert!(reloaded.mcp_server("files").unwrap().is_enabled());
    assert!(reloaded.mcp_server("docs").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A server the file does not hold is created switched off; switched on there is
/// nothing to write, because a table without the key already means on.
///
/// The created table holds the switch and nothing else, so the loader keeps
/// refusing it until it is given a way in — an unreachable server is what the
/// loader refuses everywhere else, and this call is not the one that guesses which
/// program was meant. The last step here writes that way in and shows the switch
/// surviving it.
#[test]
fn a_server_that_is_not_in_the_file_yet_is_created_switched_off() {
    let dir = temp_dir("create");
    let path = write_config(&dir, "# nothing configured\n");

    set_mcp_server_enabled(&path, "later", true).unwrap();
    let untouched = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        untouched, "# nothing configured\n",
        "turning on a server that is not there changes nothing"
    );

    set_mcp_server_enabled(&path, "later", false).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("[mcp.servers.later]"), "{written}");
    assert!(written.contains("enabled = false"), "{written}");
    assert!(written.contains("# nothing configured"), "{written}");

    let error = AivoraConfig::load_from(&dir)
        .expect_err("a table with only a switch has no way to be reached");
    assert!(format!("{error:#}").contains("\"later\""), "{error:#}");

    std::fs::write(&path, format!("{written}command = \"my-mcp-later\"\n")).unwrap();
    let config = AivoraConfig::load_from(&dir).expect("a server with a command loads");
    assert!(!config.mcp_server("later").unwrap().is_enabled());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The switch refuses a key that is not a server table, rather than writing a
/// second meaning into a file it cannot read.
#[test]
fn switching_a_table_that_is_not_a_server_says_so() {
    let dir = temp_dir("notatable");
    let path = write_config(&dir, "mcp = \"servers\"\n");
    let error = set_mcp_server_enabled(&path, "files", false).unwrap_err();
    assert!(format!("{error:#}").contains("`mcp`"), "{error:#}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An inline table is a table too: `mcp = { servers = { files = { command = "x" } } }`
/// is a config a user can write, and the switch has to find its way into it.
#[test]
fn a_server_written_as_an_inline_table_can_be_switched() {
    let dir = temp_dir("inline");
    let path = write_config(
        &dir,
        "mcp = { servers = { files = { command = \"my-mcp-files\" } } }\n",
    );
    set_mcp_server_enabled(&path, "files", false).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("enabled = false"), "{written}");
    let config = AivoraConfig::load_from(&dir).unwrap();
    assert!(!config.mcp_server("files").unwrap().is_enabled());
    let _ = std::fs::remove_dir_all(&dir);
}
