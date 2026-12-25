//! MCP servers: the `[mcp.servers.<id>]` tables, what shape makes them
//! reachable, and the switch the panel writes.
//!
//! A server is described by the shape of its table rather than by a word, because
//! the shape is what a client has to act on: a table with `command` is a process
//! to start, a table with `url` is an endpoint to call. `transport`, when the user
//! writes it, is a promise about that shape and is checked against it — a
//! disagreement is refused at load rather than quietly resolved one way, because
//! either reading would start something the user did not describe.
//!
//! Nothing here starts a server or reads a token. This module owns the file and
//! the shape; `aivora-mcp` owns the protocol. The one exception is
//! [`expand_env_placeholders`], which the client calls while building a request
//! and which lives here so the spelling `"${NAME}"` is defined once.
//!
//! ```toml
//! [mcp.servers.files]
//! command = "my-mcp-files"
//! args = ["--root", "."]
//! timeout_secs = 15
//!
//! [mcp.servers.docs]
//! url = "https://mcp.example.com/mcp"
//! bearer_token_env = "DOCS_MCP_TOKEN"   # a variable name, never the token
//!
//! [mcp.servers.docs.headers]
//! "X-Workspace" = "${WORKSPACE_ID}"
//! ```

use crate::{is_env_var_name, AivoraConfig, MAX_ENV_NAME_LEN};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use toml_edit::{Item, Table, Value};

/// The key that switches one server on or off.
const ENABLED_KEY: &str = "enabled";

/// The table every MCP server lives under: `[mcp.servers.<id>]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpConfig {
    /// The configured servers, by id. A `BTreeMap` and not a `HashMap`: two runs
    /// over one file have to start the servers in the same order and list them in
    /// the same rows.
    #[serde(default)]
    pub servers: BTreeMap<String, McpServerConfig>,
}

/// One `[mcp.servers.<id>]` table.
///
/// Every field is optional in the file, because which ones are required is
/// decided by the shape the others give the table; [`Self::transport`] is where
/// that decision lives.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// Whether the server is used. Absent means on: a table somebody wrote is a
    /// server they meant to use, and the panel only ever writes `false`.
    ///
    /// An `Option<bool>` rather than a `bool` for the reason the rest of this
    /// crate gives: a plain `bool` would default to `false`, so every config that
    /// never mentions the key would silently switch its servers off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// How long one request may take, in seconds. Absent means the client's own
    /// budget. A written 0 is refused: omit the key for the client's budget
    /// rather than spelling it 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// `"stdio"`, `"http"` or `"streamable-http"`, when the user wants to say it
    /// out loud. It has to agree with the rest of the table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// The program to start, for a stdio server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Arguments for that program.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Extra environment variables for that program.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The endpoint to POST to, for a server reached over HTTP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Headers sent with every request. A value may hold `"${NAME}"`, filled in
    /// from the environment when the request is built.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Name of the environment variable holding the bearer token. A name, not a
    /// token: the value is read when the client connects and is never written
    /// anywhere. A value that cannot be a variable name is refused at load, for
    /// the reason `api_key_env` is: it is a secret that has been written to a
    /// file, and an error message is the last place it should appear again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env: Option<String>,
}

/// How a server is reached.
///
/// The two halves carry what the transport needs and nothing else, so a caller
/// that matches on this has everything to open the connection and no way to read
/// a field that does not belong to the shape it chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpTransport {
    /// A child process spoken to over its stdin and stdout.
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    /// An endpoint spoken to with JSON-RPC over HTTP.
    Http {
        url: String,
        headers: BTreeMap<String, String>,
        /// Empty when the server needs no token.
        bearer_token_env: String,
    },
}

impl McpTransport {
    /// The word this transport is written as in a config file.
    pub fn kind(&self) -> &'static str {
        match self {
            McpTransport::Stdio { .. } => "stdio",
            McpTransport::Http { .. } => "http",
        }
    }

    pub fn is_stdio(&self) -> bool {
        matches!(self, McpTransport::Stdio { .. })
    }

    pub fn is_http(&self) -> bool {
        matches!(self, McpTransport::Http { .. })
    }
}

impl McpServerConfig {
    /// Whether this server is used. On unless the file says otherwise.
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    /// Which transport the shape of this table describes.
    ///
    /// `id` is the table key, and it is in every message: a config with a dozen
    /// servers has to say which one it is refusing.
    ///
    /// The shape decides, in this order:
    /// - both `command` and `url`, or neither: refused. Two ways to start one
    ///   server is a table that was half-edited, and guessing which half the user
    ///   meant is how the wrong program gets started.
    /// - `command`: a stdio server; `url`: an HTTP server.
    /// - `transport`, if written, has to name the one the shape gave.
    pub fn transport(&self, id: &str) -> Result<McpTransport> {
        if self.timeout_secs == Some(0) {
            bail!(
                "mcp server {id:?}: timeout_secs = 0 is not a timeout; omit the key to use the \
                 client's own budget, or write 1 or more seconds"
            );
        }
        // An empty string is not a command and not a URL: it is a key somebody
        // emptied, which reads as absent rather than as a program named "".
        let command = self
            .command
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let url = self
            .url
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let shape = match (command, url) {
            (Some(_), Some(_)) => bail!(
                "mcp server {id:?} has both `command` and `url`: a server is started one way or \
                 the other. Keep `command` (and `args`) to run it as a subprocess, or keep `url` \
                 to reach it over HTTP, and remove the other"
            ),
            (None, None) => bail!(
                "mcp server {id:?} has neither `command` nor `url`, so there is no way to reach \
                 it. Write `command` to start it as a subprocess, or `url` to reach it over HTTP"
            ),
            (Some(command), None) => McpTransport::Stdio {
                command: command.to_string(),
                args: self.args.clone(),
                env: self.env.clone(),
            },
            (None, Some(url)) => McpTransport::Http {
                url: url.to_string(),
                headers: self.headers.clone(),
                bearer_token_env: self
                    .bearer_token_env
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            },
        };
        if let Some(word) = self
            .transport
            .as_deref()
            .map(str::trim)
            .filter(|word| !word.is_empty())
        {
            let named = match word {
                "stdio" => "stdio",
                "http" | "streamable-http" => "http",
                other => bail!(
                    "mcp server {id:?}: transport = {other:?} is not a transport; write \
                     \"stdio\", \"http\" or \"streamable-http\", or omit the key — the shape of \
                     the table already says which one it is"
                ),
            };
            if named != shape.kind() {
                bail!(
                    "mcp server {id:?}: transport = {word:?} does not match the table, which has \
                     a {shape_word} server in it because it holds {} instead of {}. Remove the \
                     `transport` key, or make the table agree with it",
                    if shape.is_stdio() {
                        "`command`"
                    } else {
                        "`url`"
                    },
                    if shape.is_stdio() {
                        "`url`"
                    } else {
                        "`command`"
                    },
                    shape_word = shape.kind(),
                );
            }
        }
        if let McpTransport::Http {
            bearer_token_env, ..
        } = &shape
        {
            check_bearer_token_env(id, bearer_token_env)?;
        }
        Ok(shape)
    }
}

/// Refuse a `bearer_token_env` that holds a token instead of a name.
///
/// Empty stays legal: it is how a server says "this endpoint needs no token".
/// The message describes the shape it wanted and the field to edit, and never the
/// value: that value is a secret which has just been written into a file.
fn check_bearer_token_env(id: &str, name: &str) -> Result<()> {
    if name.is_empty() || (is_env_var_name(name) && name.len() <= MAX_ENV_NAME_LEN) {
        return Ok(());
    }
    bail!(
        "mcp server {id:?}: bearer_token_env holds a value that looks like a token was given \
         where a variable name belongs. That field names the environment variable the token is \
         read from — letters, digits and underscores, not starting with a digit — and the value \
         there cannot be such a name. Put the token in the value of the variable this field \
         names, and if what was written there was a real token, rotate it: it has been written \
         to a file."
    )
}

/// One server as it was read, with the id it is listed under.
///
/// The id travels beside the table rather than inside it because it is the table
/// key, and every message about a server — a refusal, a panel row, a tool name —
/// needs to name the server.
#[derive(Debug, Clone)]
pub struct McpServerEntry {
    pub id: String,
    pub config: McpServerConfig,
}

impl McpServerEntry {
    /// See [`McpServerConfig::transport`].
    pub fn transport(&self) -> Result<McpTransport> {
        self.config.transport(&self.id)
    }

    /// See [`McpServerConfig::is_enabled`].
    pub fn is_enabled(&self) -> bool {
        self.config.is_enabled()
    }
}

impl AivoraConfig {
    /// Every configured MCP server, in id order.
    ///
    /// Switched-off servers are in the list too: the panel shows them with their
    /// state and offers to turn them on, and the client is the one that decides
    /// what to open. The order is the `BTreeMap`'s, so two runs over one file
    /// describe the same servers in the same rows.
    pub fn mcp_servers(&self) -> Vec<McpServerEntry> {
        self.mcp
            .servers
            .iter()
            .map(|(id, config)| McpServerEntry {
                id: id.clone(),
                config: config.clone(),
            })
            .collect()
    }

    /// One server by the id its table is keyed under.
    pub fn mcp_server(&self, id: &str) -> Option<&McpServerConfig> {
        self.mcp.servers.get(id)
    }
}

/// Refuse every server table that does not describe a way to reach it.
///
/// This runs at load, before anything can act on the table, so a config that
/// names a server twice over — or names none — is an error the user reads at
/// start-up with the server's id in it, rather than a start-up that quietly
/// skips a server they configured.
pub(crate) fn check_servers(config: &AivoraConfig) -> Result<()> {
    for (id, server) in config.mcp.servers.iter() {
        server.transport(id)?;
    }
    Ok(())
}

/// Expand every `"${NAME}"` in `text` from the environment.
///
/// `label` names the field in the message — `mcp server "docs" header
/// "X-Workspace"` — so a missing variable can be found without opening the file.
///
/// The value of the variable is inserted as it is; a variable that is not set is
/// an error that names the variable and never a value, because the values this
/// runs over are header values and a token may be among them. A `"${"` with no
/// closing brace is refused too: silently leaving it in place would send a header
/// holding the placeholder text to a server that would then reject the request
/// with a message about the header, not about the typo.
pub fn expand_env_placeholders(text: &str, label: &str) -> Result<String> {
    if !text.contains("${") {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find('}') else {
            bail!(
                "{label}: the value has a `${{` with no closing brace, so it cannot be read as a \
                 placeholder. Write `${{NAME}}`, or remove the `${{`"
            );
        };
        let name = &after[..end];
        if !is_env_var_name(name) || name.len() > MAX_ENV_NAME_LEN {
            bail!(
                "{label}: `${{{name}}}` is not a placeholder: between the braces has to be an \
                 environment variable name — letters, digits and underscores, not starting with \
                 a digit"
            );
        }
        match std::env::var(name) {
            Ok(value) => out.push_str(&value),
            Err(std::env::VarError::NotUnicode(_)) => bail!(
                "{label}: the environment variable {name} is set to text that is not valid UTF-8, \
                 so it cannot be sent"
            ),
            Err(_) => bail!(
                "{label}: the environment variable {name} is not set, so `${{{name}}}` cannot be \
                 filled in. Set it, or write the value in the config instead"
            ),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Switch one server on or off in the file at `config_path`.
///
/// The edit goes through [`crate::models::write_document`], so it is atomic, it
/// keeps the comments and every other table, and it resolves a config that is a
/// symlink to the file the link names.
///
/// A server the file does not hold yet is created, switched off, when the switch
/// says something: `enabled = false` is written as a `[mcp.servers.<id>]` table
/// holding that one key, while `enabled = true` is what a table without the key
/// already means — writing it would leave behind a table with no `command` and no
/// `url`, which the loader refuses. Turning a server back on is therefore a call
/// with `true` against a table that exists.
///
/// The created table holds the switch and nothing else, so until a `command` or a
/// `url` is written into it the config will not load: an unreachable server is
/// what [`McpServerConfig::transport`] refuses, and this is not the function that
/// gets to guess which program the user meant. The panel calls it for the ids it
/// listed, which are servers that have one.
pub fn set_mcp_server_enabled(config_path: &Path, id: &str, enabled: bool) -> Result<()> {
    let id = id.trim();
    if id.is_empty() {
        bail!(
            "an MCP server is switched on or off by id, and the id given is empty: the panel \
             passes the key of the `[mcp.servers.<id>]` table it listed"
        );
    }
    let mut doc = crate::models::read_document(config_path)?;
    {
        let root = doc.as_table_mut();
        let mcp = root
            .entry("mcp")
            .or_insert_with(|| Item::Table(Table::new()));
        let Some(mcp) = mcp.as_table_like_mut() else {
            bail!(
                "`mcp` in {} is not a table, so no server can be switched there; write it as \
                 `[mcp.servers.<id>]` tables",
                config_path.display()
            );
        };
        let servers = mcp
            .entry("servers")
            .or_insert_with(|| Item::Table(Table::new()));
        let Some(servers) = servers.as_table_like_mut() else {
            bail!(
                "`mcp.servers` in {} is not a table of servers, so no server can be switched \
                 there; write it as `[mcp.servers.<id>]` tables",
                config_path.display()
            );
        };
        match servers.get_mut(id) {
            Some(item) => {
                let Some(server) = item.as_table_like_mut() else {
                    bail!(
                        "`mcp.servers.{id}` in {} is not a table, so it cannot hold `enabled`; \
                         write it as a `[mcp.servers.{id}]` table",
                        config_path.display()
                    );
                };
                if !set_enabled_key(server, enabled) {
                    return Ok(());
                }
            }
            None => {
                if enabled {
                    return Ok(());
                }
                let mut table = Table::new();
                table.insert(ENABLED_KEY, Item::Value(Value::from(false)));
                servers.insert(id, Item::Table(table));
            }
        }
    }
    crate::models::write_document(config_path, &doc)
}

/// Put `enabled` into `table`, and answer whether anything changed.
///
/// A value already in the state that was asked for is left alone, so a panel that
/// writes what is already there does not rewrite the file. A value being changed
/// keeps the decor it arrived with: the comment at the end of the line is the
/// user's note about that key, and a switch is no reason to delete it.
fn set_enabled_key(table: &mut dyn toml_edit::TableLike, enabled: bool) -> bool {
    match table.get_mut(ENABLED_KEY) {
        Some(item) => match item {
            Item::Value(Value::Boolean(existing)) if *existing.value() == enabled => false,
            Item::Value(value) => {
                let decor = value.decor().clone();
                let mut new = Value::from(enabled);
                *new.decor_mut() = decor;
                *value = new;
                true
            }
            item => {
                *item = Item::Value(Value::from(enabled));
                true
            }
        },
        None => {
            table.insert(ENABLED_KEY, Item::Value(Value::from(enabled)));
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio_server() -> McpServerConfig {
        McpServerConfig {
            command: Some("my-server".to_string()),
            args: vec!["--root".to_string()],
            ..McpServerConfig::default()
        }
    }

    /// The shape decides before anything else can be asked about the server.
    #[test]
    fn the_shape_of_the_table_names_the_transport() {
        let transport = stdio_server().transport("files").unwrap();
        assert_eq!(transport.kind(), "stdio");
        assert!(transport.is_stdio());
        let McpTransport::Stdio { command, args, .. } = transport else {
            panic!("a table with a command is a stdio server");
        };
        assert_eq!(command, "my-server");
        assert_eq!(args, vec!["--root".to_string()]);
    }

    /// A `transport` word that agrees costs nothing, whichever spelling of HTTP
    /// it is: the field exists so the user can say it, not so it can disagree.
    #[test]
    fn a_transport_word_that_agrees_is_accepted() {
        for word in ["http", "streamable-http"] {
            let server = McpServerConfig {
                transport: Some(word.to_string()),
                url: Some("https://example.test/mcp".to_string()),
                ..McpServerConfig::default()
            };
            assert_eq!(server.transport("docs").unwrap().kind(), "http", "{word}");
        }
        let server = McpServerConfig {
            transport: Some("stdio".to_string()),
            ..stdio_server()
        };
        assert!(server.transport("files").unwrap().is_stdio());
    }

    /// An empty `command` is a key somebody emptied, so it reads as absent and the
    /// refusal names the table rather than the empty string.
    #[test]
    fn an_emptied_command_is_not_a_command() {
        let server = McpServerConfig {
            command: Some("   ".to_string()),
            ..McpServerConfig::default()
        };
        let error = server.transport("blank").unwrap_err().to_string();
        assert!(error.contains("\"blank\""), "{error}");
        assert!(error.contains("neither"), "{error}");
    }

    /// No token in the message, ever: only the field and the shape it wanted.
    #[test]
    fn a_token_written_where_a_name_belongs_is_refused_without_repeating_it() {
        let server = McpServerConfig {
            url: Some("https://example.test/mcp".to_string()),
            bearer_token_env: Some("sk-live-abcdef123456".to_string()),
            ..McpServerConfig::default()
        };
        let error = format!("{:#}", server.transport("docs").unwrap_err());
        assert!(error.contains("bearer_token_env"), "{error}");
        assert!(!error.contains("abcdef123456"), "{error}");
    }

    /// A key with no placeholder is returned as it is: no copy of the environment,
    /// no error about a variable nobody named.
    #[test]
    fn a_value_without_a_placeholder_is_unchanged() {
        assert_eq!(
            expand_env_placeholders("plain value", "label").unwrap(),
            "plain value"
        );
    }

    /// A placeholder that is not closed, and one whose braces hold something that
    /// is not a variable name, are both refused before any request is built.
    #[test]
    fn a_broken_placeholder_is_refused_before_it_is_sent() {
        let unclosed = expand_env_placeholders("a-${NAME-b", "header").unwrap_err();
        assert!(
            format!("{unclosed}").contains("closing brace"),
            "{unclosed}"
        );
        let not_a_name = expand_env_placeholders("a-${NOT A NAME}-b", "header").unwrap_err();
        assert!(
            format!("{not_a_name}").contains("NOT A NAME"),
            "{not_a_name}"
        );
    }

    /// The shell-like spelling without braces is not a placeholder: only
    /// `"${NAME}"` is, so a value holding a literal `$` keeps it.
    #[test]
    fn a_bare_dollar_is_left_alone() {
        assert_eq!(
            expand_env_placeholders("cost $5 and 100%", "label").unwrap(),
            "cost $5 and 100%"
        );
    }
}
