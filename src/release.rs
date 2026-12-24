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
pub(crate) async fn run_update(check: bool) -> Result<u8> {
    let current = update::Version::parse(VERSION)
        .with_context(|| format!("this build's version `{VERSION}` is not a version"))?;
    let client = update_client(std::time::Duration::from_secs(20))?;
    let release = latest_release(&client).await?;
    // Recorded either way: the answer is worth as much when it says "nothing new"
    // as when it says otherwise, and it spares the next start a request.
    let _ = update::CheckCache {
        checked_at: now_secs(),
        latest: release.version,
    }
    .write(&update_cache_path());

    if check {
        if release.version > current {
            println!(
                "aivora {VERSION} · có bản mới {} — chạy `aivora update` để cập nhật",
                release.tag
            );
        } else {
            println!("aivora {VERSION} · đã là bản mới nhất ({})", release.tag);
        }
        return Ok(0);
    }
    if !(release.version > current) {
        println!("aivora {VERSION} · đã là bản mới nhất ({})", release.tag);
        return Ok(0);
    }

    // The archive this platform runs, and the line of the checksums file that
    // speaks for it. A release that carries neither is one this build cannot
    // install: say so before downloading a byte.
    let archive_name = format!("aivora-{}-{UPDATE_ARCHIVE}", release.tag);
    let Some(archive) = update::asset_named(&release, &archive_name) else {
        eprintln!(
            "bản {} không có {archive_name} — tải tay từ {}",
            release.tag, release.html_url
        );
        return Ok(1);
    };
    let Some(sums) = update::asset_named(&release, UPDATE_SUMS) else {
        eprintln!(
            "bản {} không có {UPDATE_SUMS} — không có gì để đối chiếu, nên không cài",
            release.tag
        );
        return Ok(1);
    };

    let sums_text = String::from_utf8_lossy(&download(&client, &sums.url).await?).to_string();
    let digests = update::parse_sums(&sums_text);
    let Some(expected) = digests.get(&archive_name) else {
        eprintln!("{UPDATE_SUMS} không có dòng nào cho {archive_name} — không cài");
        return Ok(1);
    };

    println!("đang tải {} …", release.tag);
    let bytes = download(&client, &archive.url).await?;
    // Before anything is unpacked, and long before anything is replaced.
    update::verify_sha256(&bytes, expected).with_context(|| {
        format!("{archive_name} không khớp {UPDATE_SUMS} — giữ nguyên bản đang chạy")
    })?;
    let exe = update::exe_from_zip(&bytes)
        .with_context(|| format!("{archive_name} không có một tệp thực thi"))?;

    let path = std::env::current_exe().context("find the running executable")?;
    match update::swap_binary(&path, &exe) {
        Ok(()) => {
            println!(
                "đã cập nhật lên {} — mở lại aivora để dùng bản mới",
                release.tag
            );
            Ok(0)
        }
        Err(error) => {
            // The common failure is a directory this user cannot write: the app
            // sits under a system path, or on a read-only volume. Naming the way
            // out is more use than the io error alone.
            eprintln!("chưa cập nhật được {}: {error:#}", path.display());
            if let Some(io) = error.downcast_ref::<std::io::Error>() {
                if io.kind() == std::io::ErrorKind::PermissionDenied {
                    eprintln!(
                        "thư mục này không cho ghi — chạy lại bằng một tài khoản có quyền, \
                         hoặc cài lại bằng trình cài đặt (setup .exe) hay scripts/install.ps1, \
                         cả hai đều cài vào %LOCALAPPDATA%\\Aivora\\bin"
                    );
                }
            }
            Ok(1)
        }
    }
}

/// The one-line hint a newer release is worth, or nothing.
///
/// Read from the cache when it is fresh and asked for when it is not, and silent
/// on any failure: a check that cannot reach the endpoint is not news, and a
/// start that printed a network error would be worse than one that said nothing.
pub(crate) async fn newer_release_note(cache: &Path, current: update::Version) -> Option<String> {
    if std::env::var_os("AIVORA_NO_UPDATE_CHECK").is_some() {
        return None;
    }
    let latest = match update::CheckCache::read(cache) {
        Some(entry) if entry.is_fresh(now_secs(), UPDATE_CHECK_TTL) => entry.latest,
        _ => {
            let client = update_client(std::time::Duration::from_secs(6)).ok()?;
            let release = latest_release(&client).await.ok()?;
            let _ = update::CheckCache {
                checked_at: now_secs(),
                latest: release.version,
            }
            .write(cache);
            release.version
        }
    };
    (latest > current).then(|| {
        format!(
            "bản mới {} đã có — chạy `aivora update` để cập nhật (hoặc `aivora update --check` để xem trước)",
            latest.tag()
        )
    })
}
