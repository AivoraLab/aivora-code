use super::*;

/// The cycle, as the tests name it: a day in seconds.
const DAY: u64 = 24 * 60 * 60;

fn version(tag: &str) -> update::Version {
    update::Version::parse(tag).expect("a version")
}

/// A record, as a start of an installation that updates itself would find one: the
/// day's answer, whether the one-time line has been shown, and the release a hint
/// has already named.
fn record(
    checked_at: u64,
    latest: &str,
    notified: Option<&str>,
    announced: bool,
) -> update::CheckCache {
    update::CheckCache {
        checked_at,
        latest: version(latest),
        notified_version: notified.map(version),
        announced,
    }
}

/// An installation that keeps itself current says one thing, once, and then says
/// nothing about a release at all — it installs it instead.
///
/// The three clauses of the first requirement, on one record: the first start has
/// to explain what is on and how to turn it off; the record the line leaves makes
/// every later start silent, whatever the endpoint answers; and a release that is
/// newer is a decision to install rather than a line to show. The last assertions are
/// what stops the silent release from being an update per start: a release is
/// installed once a cycle, never twice in one, and never at all by an installation
/// that does not update itself.
#[test]
fn a_self_updating_build_announces_itself_once_and_then_installs_in_silence() {
    let current = version("v0.3.2");
    let first_start = record(1_700_000_000, "v0.3.2", None, false);

    let notice = notice_for(&first_start, current, Some(current), true)
        .expect("the first start of a self-updating build says so");
    assert_eq!(notice, Notice::Enabled, "and says it about itself");
    let line = notice.line(Lang::En);
    assert!(
        line.contains("/settings"),
        "the panel that turns it off: {line}"
    );
    assert!(
        line.contains("AIVORA_NO_UPDATE_CHECK"),
        "and the variable a machine without a network would set: {line}"
    );

    // What showing the line records, and the one thing that state is for.
    let later_start = notice.record(&first_start);
    assert!(later_start.announced);
    assert_eq!(
        notice_for(&later_start, current, Some(current), true),
        None,
        "once, ever"
    );

    // A newer release changes nothing about that: it is installed, not mentioned.
    let newer = version("v0.4.0");
    assert_eq!(
        notice_for(&later_start, current, Some(newer), true),
        None,
        "a self-updating build never nags about a release"
    );
    assert_eq!(
        notice_for(&later_start, current, None, true),
        None,
        "and a check that did not answer is not news either"
    );

    let day_up = later_start.checked_at + DAY;
    assert!(
        should_apply(&later_start, day_up, newer, current, true),
        "a release newer than the running build is installed once the cycle is up"
    );
    assert!(
        !should_apply(&later_start, day_up - 1, newer, current, true),
        "twice inside one cycle is not the cycle"
    );
    assert!(
        !should_apply(&later_start, day_up, current, current, true),
        "the running build is not an update"
    );
    assert!(
        !should_apply(&later_start, day_up, newer, current, false),
        "an installation that does not update itself installs nothing by itself"
    );
}

/// An installation that does not update itself names each release once, and never
/// more than once.
///
/// The second branch's whole contract: a release it has not named is a hint, the same
/// release a second time is not, and a release newer than the one it named is news
/// again — because that is a second thing to install, not the same thing twice. The
/// last assertion is the branch's other half: naming a release is all it does, so
/// nothing is ever installed on this side of the decision.
#[test]
fn a_hand_updated_build_names_a_release_once() {
    let current = version("v0.3.2");
    let quiet = record(1_700_000_000, "v0.3.2", None, true);
    assert_eq!(
        notice_for(&quiet, current, Some(current), false),
        None,
        "nothing new, nothing said"
    );
    assert_eq!(
        notice_for(&quiet, current, None, false),
        None,
        "a check that did not answer is not news"
    );

    let newer = version("v0.4.0");
    let notice = notice_for(&quiet, current, Some(newer), false)
        .expect("a release this installation will not install");
    assert_eq!(notice, Notice::Newer(newer));
    assert!(
        notice.line(Lang::En).contains("aivora update"),
        "with the command that would install it: {}",
        notice.line(Lang::En)
    );

    let told = notice.record(&quiet);
    assert_eq!(told.notified_version, Some(newer));
    assert_eq!(
        notice_for(&told, current, Some(newer), false),
        None,
        "the same release is not news twice"
    );

    let newest = version("v0.6.0");
    let again = notice_for(&told, current, Some(newest), false).expect("a release newer still is");
    assert_eq!(again, Notice::Newer(newest));

    assert!(
        !should_apply(&quiet, quiet.checked_at + 30 * DAY, newest, current, false),
        "no release is ever installed by an installation that waits to be asked"
    );
}

/// A download that cannot be installed leaves the running build alone, says nothing,
/// and does not lock the next cycle out.
///
/// The failure is simulated where it is decided rather than where it is fetched:
/// bytes that do not match the published digest, bytes that match it and are not an
/// archive, an empty download, a sums line that is not a digest — each is a refusal
/// rather than a panic, which is the property that matters, because the code after
/// this one writes over the file the process is running from. The record a failed
/// attempt leaves is the same answer dated now: nothing is said twice, the next start
/// does not try again, and a day later it does — an installation behind a broken
/// mirror is not a broken installation.
#[test]
fn a_broken_download_installs_nothing_and_is_tried_again_next_cycle() {
    let current = version("v0.3.2");
    let newer = version("v0.4.0");
    let archive = "aivora-v0.4.0-x86_64-pc-windows-msvc.zip";

    let published = aivora_gate::sha256_hex(b"the published archive");
    assert!(
        verified_executable(b"something else entirely", &published, archive).is_err(),
        "a digest that does not match is refused"
    );
    // A digest only says the bytes arrived, not that they are installable.
    let rubbish = aivora_gate::sha256_hex(b"not a zip at all");
    assert!(
        verified_executable(b"not a zip at all", &rubbish, archive).is_err(),
        "an archive that is not one is refused"
    );
    assert!(
        verified_executable(b"", &aivora_gate::sha256_hex(b""), archive).is_err(),
        "an empty download is refused"
    );
    assert!(
        verified_executable(b"anything", "not a digest", archive).is_err(),
        "a sums line that is not a digest is refused, not believed"
    );

    // The record a failed attempt leaves: the same answer, dated now.
    let attempted = record(1_700_000_000, "v0.4.0", None, true);
    let failed = after_failed_apply(&attempted, attempted.checked_at + 60);
    assert_eq!(failed.latest, attempted.latest, "the answer is kept");
    assert!(
        failed.announced,
        "the one-time line is not shown a second time"
    );
    assert_eq!(failed.notified_version, None, "nothing else moves");
    assert!(
        !should_apply(&failed, failed.checked_at, newer, current, true),
        "one failure is not one attempt per start"
    );
    assert!(
        should_apply(&failed, failed.checked_at + DAY, newer, current, true),
        "and the next cycle tries again"
    );
    assert_eq!(
        notice_for(&failed, current, Some(newer), true),
        None,
        "a failed attempt says nothing at all"
    );
}

/// Both sentences exist in both languages, and the Vietnamese one is Vietnamese.
///
/// The lines a reader sees about updating come from one place, and this is what says
/// that place was filled in twice rather than once: every sentence is present, names
/// what it has to name, and is not the English one copied across.
#[test]
fn the_two_notices_read_in_both_languages() {
    let newer = Notice::Newer(version("v0.4.0"));
    for lang in [Lang::En, Lang::Vi] {
        let announcement = Notice::Enabled.line(lang);
        assert!(
            announcement.contains("/settings") && announcement.contains("AIVORA_NO_UPDATE_CHECK"),
            "both ways to turn it off, in every language: {announcement}"
        );
        let hint = newer.line(lang);
        assert!(
            hint.contains("v0.4.0"),
            "the hint names the release: {hint}"
        );
        assert!(
            hint.contains("aivora update"),
            "and the command that installs it: {hint}"
        );
    }
    assert_ne!(
        Notice::Enabled.line(Lang::En),
        Notice::Enabled.line(Lang::Vi),
        "the announcement is translated, not copied"
    );
    assert_ne!(
        newer.line(Lang::En),
        newer.line(Lang::Vi),
        "and so is the hint"
    );
    assert!(
        Notice::Enabled.line(Lang::Vi).contains("tắt"),
        "the Vietnamese announcement is Vietnamese: {}",
        Notice::Enabled.line(Lang::Vi)
    );
    assert!(
        newer.line(Lang::Vi).contains("bản mới"),
        "and so is the hint: {}",
        newer.line(Lang::Vi)
    );
}

/// The columns of words a notice box holds once its frame and its padding are
/// taken off the width the surface asks for.
const BOX_WORDS: usize = 32;

/// How many rows `text` takes at `width`, counted the way the surface counts
/// them: greedily, on spaces.
fn rows_at(text: &str, width: usize) -> usize {
    let mut rows = 1;
    let mut used = 0;
    for word in text.split_whitespace() {
        let len = word.chars().count();
        if used == 0 {
            used = len;
        } else if used + 1 + len <= width {
            used += 1 + len;
        } else {
            rows += 1;
            used = len;
        }
    }
    rows
}

/// Both sentences are short enough for the box beside the banner, and still say
/// what a reader has to do about them.
///
/// The box is three rows of words and no more: a sentence that needed four is a
/// paragraph in a frame, and a paragraph in a frame is what the notice used to be
/// — a wall of text in the conversation, three rows of it saying where the check
/// writes and how often it runs. The panel is the way out a reader in the
/// interface has, and the variable is the way out for a machine that may not reach
/// the network; both survive being said in one clause, which is what happened to
/// the paragraph that used to hold them.
#[test]
fn the_notices_fit_the_box_beside_the_banner() {
    for lang in [Lang::En, Lang::Vi] {
        let announcement = Notice::Enabled.line(lang);
        assert!(
            rows_at(&announcement, BOX_WORDS) <= 3,
            "the announcement fits three rows of the box: {announcement}"
        );
        assert!(
            announcement.chars().count() <= 3 * BOX_WORDS,
            "and is no longer than the box is wide three times over: {announcement}"
        );
        assert!(
            announcement.contains("/settings"),
            "the row that turns it off, in every language: {announcement}"
        );

        let hint = Notice::Newer(version("v0.4.0")).line(lang);
        assert!(
            rows_at(&hint, BOX_WORDS) <= 2,
            "the hint fits two rows of the box: {hint}"
        );
        assert!(
            hint.contains("v0.4.0") && hint.contains("aivora update"),
            "and still names the release and the command that installs it: {hint}"
        );
    }
}

/// The environment can stop the request, and only an explicit `0` says not to.
///
/// This is the one variable read before either branch, because the request is the
/// thing a machine without a network is refusing. It is asserted on the value rather
/// than on the process's environment: `AIVORA_NO_UPDATE_CHECK` is one cell of one
/// process, and a test that moved it would be deciding what every other test running
/// beside it sees.
#[test]
fn the_environment_stops_the_request_unless_it_says_zero() {
    use std::ffi::OsStr;
    assert!(!stops_the_check(None), "an unset variable refuses nothing");
    assert!(
        !stops_the_check(Some(OsStr::new(""))),
        "an exported but empty value leaves it on"
    );
    assert!(
        !stops_the_check(Some(OsStr::new("0"))),
        "0 is not an instruction to stop"
    );
    for value in ["1", "yes", "true", "anything"] {
        assert!(
            stops_the_check(Some(OsStr::new(value))),
            "`{value}` is a refusal"
        );
    }
}

/// The file a previous build left says nothing yet, and is read as saying it.
///
/// An installation upgrading from a build that stored only the timestamp and the tag
/// is the state this whole piece of the record has to keep working. It reads, the
/// two fields it never had are defaults, and the first start under the new build is
/// therefore the first start that knows about the announcement — which is what makes
/// the line appear once on a machine that upgraded rather than never. Written back,
/// the record is the one the next start reads: silent.
#[test]
fn a_cache_from_the_previous_build_has_said_nothing_yet() {
    let dir = TempDir::new("auto-update-old-cache");
    let path = dir.0.join("update-check");
    std::fs::write(&path, "1700000000 v0.3.2\n").expect("the record a previous build leaves");

    let current = version("v0.3.2");
    let cache = update::CheckCache::read(&path).expect("the old file still reads");
    assert_eq!(cache.notified_version, None, "nothing was hinted");
    assert!(!cache.announced, "nothing was announced");

    let notice = notice_for(&cache, current, Some(current), true).expect("the announcement");
    let written = notice.record(&cache);
    written.write(&path).expect("write the record");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read the file"),
        "1700000000 v0.3.2 announced=1\n",
        "the line grew one field and kept its shape"
    );
    let read_back = update::CheckCache::read(&path).expect("what was written reads back");
    assert_eq!(read_back, written);
    assert_eq!(
        notice_for(&read_back, current, Some(current), true),
        None,
        "and the next start is silent"
    );

    // The other branch has nothing to say about this record either: it names no
    // release newer than the running build.
    assert_eq!(
        notice_for(&cache, current, Some(current), false),
        None,
        "a release that is not newer is not news"
    );
}
