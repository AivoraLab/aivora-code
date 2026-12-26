use super::*;

/// Where the release endpoint lives, and what this build calls itself when it
/// asks. The endpoint wants a user agent, and one that names the version makes a
/// server log worth reading.
const RELEASES_LATEST: &str = "https://api.github.com/repos/AivoraLab/aivora-code/releases/latest";
const UPDATE_USER_AGENT: &str = concat!("aivora-code/", env!("CARGO_PKG_VERSION"));
/// How long an answer is taken as current.
///
/// A day: opening the app should not cost a request every time, and a release
/// published this morning is still worth mentioning tomorrow.
const UPDATE_CHECK_TTL: u64 = 24 * 60 * 60;
/// The archive the release carries the executable in, for this platform.
const UPDATE_ARCHIVE: &str = "x86_64-pc-windows-msvc.zip";
/// The checksums file beside it.
const UPDATE_SUMS: &str = "SHA256SUMS.txt";

/// Where the last answer is remembered, under the agent's own directory.
pub(crate) fn update_cache_path() -> PathBuf {
    agent_dir().join("update-check")
}

/// Seconds since the epoch, as the cache records them.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

/// The client every update request goes through: one user agent, one timeout.
fn update_client(timeout: std::time::Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(UPDATE_USER_AGENT)
        .timeout(timeout)
        .build()
        .context("build the update request")
}

/// The latest published release, as the endpoint states it.
async fn latest_release(client: &reqwest::Client) -> Result<update::Release> {
    let body = client
        .get(RELEASES_LATEST)
        .send()
        .await
        .context("ask for the latest release")?
        .error_for_status()
        .context("the release endpoint answered")?
        .text()
        .await
        .context("read the latest release")?;
    update::release_from_json(&body)
}

/// Download `url` into memory: a release asset is a few megabytes, and verifying
/// a checksum means holding all of it anyway.
pub(crate) async fn download(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("download {url}"))?
        .error_for_status()
        .with_context(|| format!("download {url}"))?;
    Ok(response
        .bytes()
        .await
        .with_context(|| format!("read {url}"))?
        .to_vec())
}

/// `aivora update [--check]`.
///
/// Two jobs, and they are the same job up to the download: ask the release
/// endpoint what the latest tag is, compare it with this build, and either say so
/// or fetch it. `--check` stops at the answer, which is what a script wants and
/// what a reader wants before letting something replace their executable.
///
/// Nothing is replaced until the archive's digest matches the one the release
/// publishes: a file that arrived wrong is worse than a file that did not arrive,
/// because the second one leaves a working installation behind.
pub(crate) async fn run_update(check: bool, lang: Lang) -> Result<u8> {
    let current = update::Version::parse(VERSION)
        .with_context(|| format!("this build's version `{VERSION}` is not a version"))?;
    let client = update_client(std::time::Duration::from_secs(20))?;
    let release = latest_release(&client).await?;
    // Recorded either way: the answer is worth as much when it says "nothing new"
    // as when it says otherwise, and it spares the next start a request. The two
    // notice fields are carried over rather than cleared — asking by hand is not a
    // reason to show a line a start has already shown.
    let cache_path = update_cache_path();
    let mut record =
        update::CheckCache::read(&cache_path).unwrap_or_else(update::CheckCache::unchecked);
    record.checked_at = now_secs();
    record.latest = release.version;
    let _ = record.write(&cache_path);

    if check {
        if release.version > current {
            println!(
                "{}",
                lang::update::available(lang)
                    .replace("{version}", VERSION)
                    .replace("{}", &release.tag)
            );
        } else {
            println!(
                "{}",
                lang::update::current(lang)
                    .replace("{version}", VERSION)
                    .replace("{tag}", &release.tag)
            );
        }
        return Ok(0);
    }
    if !(release.version > current) {
        println!(
            "{}",
            lang::update::current(lang)
                .replace("{version}", VERSION)
                .replace("{tag}", &release.tag)
        );
        return Ok(0);
    }

    // The archive this platform runs, and the line of the checksums file that
    // speaks for it. A release that carries neither is one this build cannot
    // install: say so before downloading a byte.
    let archive_name = format!("aivora-{}-{UPDATE_ARCHIVE}", release.tag);
    let Some(archive) = update::asset_named(&release, &archive_name) else {
        eprintln!(
            "{}",
            lang::update::missing_archive(lang)
                .replace("{}", &release.tag)
                .replace("{archive}", &archive_name)
                .replace("{url}", &release.html_url)
        );
        return Ok(1);
    };
    let Some(sums) = update::asset_named(&release, UPDATE_SUMS) else {
        eprintln!(
            "{}",
            lang::update::missing_sums(lang)
                .replace("{}", &release.tag)
                .replace("{sums}", UPDATE_SUMS)
        );
        return Ok(1);
    };

    let sums_text = String::from_utf8_lossy(&download(&client, &sums.url).await?).to_string();
    let digests = update::parse_sums(&sums_text);
    let Some(expected) = digests.get(&archive_name) else {
        eprintln!(
            "{}",
            lang::update::no_sums_line(lang)
                .replace("{sums}", UPDATE_SUMS)
                .replace("{archive}", &archive_name)
        );
        return Ok(1);
    };

    println!(
        "{}",
        lang::update::downloading(lang).replace("{tag}", &release.tag)
    );
    let bytes = download(&client, &archive.url).await?;
    // Before anything is unpacked, and long before anything is replaced.
    update::verify_sha256(&bytes, expected).with_context(|| {
        lang::update::mismatch(lang)
            .replace("{archive}", &archive_name)
            .replace("{sums}", UPDATE_SUMS)
    })?;
    let exe = update::exe_from_zip(&bytes)
        .with_context(|| lang::update::no_executable(lang).replace("{archive}", &archive_name))?;

    let path = std::env::current_exe().context("find the running executable")?;
    match update::swap_binary(&path, &exe) {
        Ok(()) => {
            println!(
                "{}",
                lang::update::installed(lang).replace("{}", &release.tag)
            );
            Ok(0)
        }
        Err(error) => {
            // The common failure is a directory this user cannot write: the app
            // sits under a system path, or on a read-only volume. Naming the way
            // out is more use than the io error alone.
            eprintln!(
                "{}",
                lang::update::failed(lang)
                    .replace("{path}", &path.display().to_string())
                    .replace("{error}", &format!("{error:#}"))
            );
            if let Some(io) = error.downcast_ref::<std::io::Error>() {
                if io.kind() == std::io::ErrorKind::PermissionDenied {
                    eprintln!("{}", lang::update::read_only(lang));
                }
            }
            Ok(1)
        }
    }
}

/// The one line a start may show about updates, and what showing it records.
///
/// Two shapes, and which one is possible at all is the config's answer:
///
/// - [`Notice::Enabled`] is the single line an installation that keeps itself
///   current says about it — that it does, and the two ways to stop it. Said once,
///   ever: a notice a reader cannot stop being shown is one they learn to skip, and
///   this one is about a decision they can change rather than about a release.
/// - [`Notice::Newer`] is the one hint an installation that does *not* keep itself
///   current is worth: the release, and the command that installs it. One per
///   release, not one per start, because the reader has already been told.
///
/// The words are not carried here, only the fact: `line` asks `lang` for them, so
/// the decision can be made and asserted on without a language and without a
/// terminal, and every sentence a reader sees is still in one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Notice {
    /// The one-time line about auto-update being on.
    Enabled,
    /// A release this installation will not install by itself.
    Newer(update::Version),
}

impl Notice {
    /// The words for this notice, in the language the run was started in.
    pub(crate) fn line(&self, lang: Lang) -> String {
        match self {
            Notice::Enabled => lang::update::auto_update_enabled(lang).to_string(),
            Notice::Newer(version) => lang::update::newer_ready(lang).replace("{}", &version.tag()),
        }
    }

    /// The record as it stands once this line has been shown.
    ///
    /// A copy with one field set, because the record is the whole answer to "may
    /// this be said again": the announcement is a flag, and a hint is the release
    /// it named — so a release newer than that one is news again while the same one
    /// never is.
    pub(crate) fn record(&self, cache: &update::CheckCache) -> update::CheckCache {
        let mut record = cache.clone();
        match self {
            Notice::Enabled => record.announced = true,
            Notice::Newer(version) => record.notified_version = Some(*version),
        }
        record
    }
}

/// What this start should say, decided without a socket and without a clock.
///
/// `latest` is the newest release this start knows about — the record's answer
/// while it is fresh, the endpoint's when it is not, and `None` when neither could
/// be had. Every branch is silence on purpose:
///
/// - an installation that keeps itself current installs the release instead of
///   naming it, so its only line is the announcement, and only until it is made;
/// - one that does not is told once per release, which is what `notified_version`
///   holds. A release it has already named is not mentioned again, and a release
///   newer than the one it named is — that is a second thing to install, not the
///   same thing twice.
pub(crate) fn notice_for(
    cache: &update::CheckCache,
    current: update::Version,
    latest: Option<update::Version>,
    auto_update: bool,
) -> Option<Notice> {
    if auto_update {
        return (!cache.announced).then_some(Notice::Enabled);
    }
    let latest = latest?;
    (latest > current && cache.notified_version != Some(latest)).then_some(Notice::Newer(latest))
}

/// Whether this start is the one that asks the endpoint.
///
/// A record fresher than the cycle is the answer, and asking again would be the
/// request the record exists to save. Everything that has to ask, asks through
/// here, so "once a day" is one rule rather than one per caller.
pub(crate) fn due(cache: &update::CheckCache, now: u64) -> bool {
    !cache.is_fresh(now, UPDATE_CHECK_TTL)
}

/// Whether this start should install `latest` over the running build.
///
/// Three ways to be false, and each of them is a reason to leave the installation
/// alone: an installation that does not keep itself current installs nothing by
/// itself, whatever it finds; a release that is not newer than the running build is
/// not an update; and a record fresher than the cycle means this start has already
/// had its turn — including the turn that failed, which is what stops a machine
/// behind a broken mirror from trying, and failing, at every start.
///
/// Pure on purpose: the download, the digest and the rename are the expensive and
/// dangerous part, and whether an update is allowed at all is a question these
/// arguments answer.
pub(crate) fn should_apply(
    cache: &update::CheckCache,
    now: u64,
    latest: update::Version,
    current: update::Version,
    auto_update: bool,
) -> bool {
    auto_update && latest > current && due(cache, now)
}

/// The record a failed attempt leaves behind: the same answer, dated now.
///
/// Nothing else moves. A release a start has already hinted at stays hinted and the
/// announcement stays made, so a failed download does not cost the reader a line they
/// have already been shown twice. The date does move, and that is the whole
/// point: a machine whose mirror is down would otherwise fetch, refuse and retry at
/// every start, which is worse for the machine and worse for the mirror than trying
/// once a cycle. A day from now it tries again, which is why a failure cannot lock
/// an installation out of ever updating.
pub(crate) fn after_failed_apply(
    cache: &update::CheckCache,
    checked_at: u64,
) -> update::CheckCache {
    update::CheckCache {
        checked_at,
        ..cache.clone()
    }
}

/// The executable `bytes` carries, or the reason they carry none.
///
/// The digest first, and before anything is unpacked: a file that arrived wrong is
/// worse than a file that did not arrive, because the second one leaves a working
/// installation behind and the first one leaves a broken one. Then the archive
/// itself, which refuses an entry list it cannot read with confidence — no
/// executable, more than one, or one named something else.
///
/// The refusals are returned rather than acted on, so the caller that has nobody to
/// tell can drop them and the caller that has somebody to tell can say them. What
/// matters more is the other direction: bytes that are not an archive, a digest that
/// is not one, an empty download — every one of them is an `Err` here, and none of
/// them can reach the code that writes over the running executable.
pub(crate) fn verified_executable(bytes: &[u8], expected: &str, archive: &str) -> Result<Vec<u8>> {
    update::verify_sha256(bytes, expected)
        .with_context(|| format!("{archive} does not match {UPDATE_SUMS}"))?;
    update::exe_from_zip(bytes).with_context(|| format!("{archive} holds no executable"))
}

/// Whether `value` is an instruction to stop asking.
///
/// `None` is the variable being unset, which refuses nothing. An explicit `0` and an
/// empty value are the two ways a shell says "leave it on" — a script that exports
/// the variable unconditionally, an `.env` that names it and sets nothing — and both
/// are read as they are by the config crate when it decides what `auto_update` means.
/// A value that is not text cannot be `0`, so it refuses: the variable exists to stop
/// the request, and only an explicit `0` says it does not.
pub(crate) fn stops_the_check(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| {
        let text = value.to_string_lossy();
        !text.is_empty() && text != "0"
    })
}

/// The environment's answer to "may this machine ask at all".
///
/// Read before either branch, because the request is the thing being refused: an
/// installation that must not reach the network — a build agent, an air-gapped box,
/// a metered link — says so once, in the environment, and this is that say-so. The
/// file key decides whether to install, which is a different question.
fn no_check_by_environment() -> bool {
    stops_the_check(std::env::var_os("AIVORA_NO_UPDATE_CHECK").as_deref())
}

/// The release check and, when this installation keeps itself current, the update
/// itself — run beside the app, reported on one line at most.
///
/// The caller spawns this and forgets it: nothing here is in front of the first
/// frame, and the line it returns arrives when it arrives. Nothing here can fail in
/// a way the reader sees either. A network that is down, a directory this account
/// cannot write, an archive whose digest does not match, an archive that is not one:
/// each is a pass that ends with the running build still exactly where it was and no
/// output at all. That is deliberate — the reader did not ask for this, so a start
/// that printed a network error at them would be worse than one that said nothing,
/// and an update that refused to install is not news, it is a program that still
/// works.
///
/// The one line it may return is [`Notice`]'s, and the record is written before it
/// is returned: a start that died between the write and the screen costs one missing
/// line, while the other order costs the same line at every start — and a one-time
/// notice that repeats is not one.
pub(crate) async fn background_update(
    path: &Path,
    current: update::Version,
    auto_update: bool,
    lang: Lang,
) -> Option<String> {
    if no_check_by_environment() {
        return None;
    }
    let now = now_secs();
    let read = update::CheckCache::read(path).unwrap_or_else(update::CheckCache::unchecked);
    // One client for both requests: the answer is a few hundred bytes and the
    // archive is a few megabytes, and twenty seconds is what the manual update
    // allows for the same pair.
    let client = update_client(std::time::Duration::from_secs(20)).ok();
    let mut record = read.clone();
    let mut release = None;
    if due(&read, now) {
        // The one request this start may make. A client that cannot be built and an
        // endpoint that does not answer are the same silence: the record keeps the
        // answer it had, nothing is written, and the next start asks again.
        if let Some(client) = &client {
            if let Ok(answer) = latest_release(client).await {
                record = update::CheckCache {
                    checked_at: now,
                    latest: answer.version,
                    ..read.clone()
                };
                release = Some(answer);
            }
        }
    }
    // What this start can say about the newest release: the answer it just recorded,
    // or the one it read, and nothing at all when the record is stale because the
    // request failed. A stale record is not "the latest is old" — it is "nobody
    // knows", and the two must not be confused: an old answer still names a release
    // the reader could install, so telling them about it from a record a day stale
    // and unreachable is a hint with no way to act on it.
    let latest = record
        .is_fresh(now, UPDATE_CHECK_TTL)
        .then_some(record.latest);

    let notice = notice_for(&record, current, latest, auto_update);
    let mut settled = notice
        .as_ref()
        .map_or_else(|| record.clone(), |notice| notice.record(&record));

    if let (Some(client), Some(answer)) = (client.as_ref(), release.as_ref()) {
        if should_apply(&read, now, answer.version, current, auto_update) {
            // A successful install is recorded as the new version's answer, and a
            // failed one as the same answer dated now — see [`after_failed_apply`].
            // Neither is said out loud: the new build runs from the next start, which
            // is what replacing a file this process is running from means.
            if install(answer, client).await.is_err() {
                settled = after_failed_apply(&settled, now);
            }
        }
    }

    if settled != read {
        let _ = settled.write(path);
    }
    notice.map(|notice| notice.line(lang))
}

/// Install `release` over the running executable, saying nothing.
///
/// The steps are `run_update`'s, in the same order and for the same reasons — the
/// archive this platform runs, the line of the checksums file that speaks for it,
/// the digest before anything is unpacked, the one executable out of the archive, and
/// only then the file that is running. What differs is what a failure means. A reader
/// who typed `aivora update` gets the reason and a way out; a start that installed
/// quietly has nobody to tell, so the error travels back up to be dropped and the
/// installation is left as it was found.
async fn install(release: &update::Release, client: &reqwest::Client) -> Result<()> {
    let archive_name = format!("aivora-{}-{UPDATE_ARCHIVE}", release.tag);
    let archive = update::asset_named(release, &archive_name)
        .with_context(|| format!("release {} has no {archive_name}", release.tag))?;
    let sums = update::asset_named(release, UPDATE_SUMS)
        .with_context(|| format!("release {} has no {UPDATE_SUMS}", release.tag))?;
    let sums_text = String::from_utf8_lossy(&download(client, &sums.url).await?).to_string();
    let expected = update::parse_sums(&sums_text)
        .get(&archive_name)
        .cloned()
        .with_context(|| format!("{UPDATE_SUMS} has no line for {archive_name}"))?;
    let bytes = download(client, &archive.url).await?;
    let exe = verified_executable(&bytes, &expected, &archive_name)?;
    let path = std::env::current_exe().context("find the running executable")?;
    update::swap_binary(&path, &exe)
}
