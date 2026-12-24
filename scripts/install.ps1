#Requires -Version 5.1
<#
.SYNOPSIS
    Installs Aivora Code on Windows, per user, without elevation.

.DESCRIPTION
    One line, in any Windows PowerShell 5.1 or PowerShell 7 prompt:

        irm https://aivoralab.tech/install.ps1 | iex

    The script resolves a release, downloads its archive and SHA256SUMS.txt, checks
    the archive's SHA-256 against the line for its own name, and only then unpacks
    aivora.exe into %LOCALAPPDATA%\Aivora\bin and puts that directory on the user
    Path. Nothing outside those two Aivora directories is written, nothing needs an
    administrator, and the whole thing is safe to run again: an existing install is
    replaced in place, which is also how an upgrade happens.

.PARAMETER Version
    The release to install, for example -Version v0.3.0. Omitted, the latest
    release is used.
#>
[CmdletBinding()]
param(
    [string] $Version
)

# The work sits inside one function on purpose. A script that arrives through `iex`
# runs in the caller's own session: a preference it sets at the top level would
# outlive the install, and a bare `return` would leave whatever called it. Inside a
# function both stay where they belong, and the closing call below is the only
# thing the session sees.
function Install-Aivora {
    [CmdletBinding()]
    param(
        [string] $Version
    )

    Set-StrictMode -Version Latest
    $ErrorActionPreference = 'Stop'

    # Older 5.1 builds still offer TLS 1.0 by default, and both GitHub endpoints
    # below refuse anything under TLS 1.2.
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    # Invoke-WebRequest redraws a progress bar for every block it writes; on 5.1 that
    # costs more time than the download itself.
    $ProgressPreference = 'SilentlyContinue'

    $repository = 'AivoraLab/aivora-code'
    $sumsName = 'SHA256SUMS.txt'

    if (-not $env:LOCALAPPDATA) {
        throw 'LOCALAPPDATA is not set, so there is no per-user directory to install into.'
    }
    $root = Join-Path $env:LOCALAPPDATA 'Aivora'
    $bin = Join-Path $root 'bin'
    $exe = Join-Path $bin 'aivora.exe'
    # The two downloads land here and are removed again before the script returns,
    # so the only thing left behind is the binary.
    $staging = Join-Path $root 'download'

    function Save-ReleaseFile {
        param(
            [string] $Uri,
            [string] $To
        )
        # A dead connection becomes a sentence rather than a wait that never ends:
        # the timeout is generous for a few megabytes and still finite.
        try {
            Invoke-WebRequest -Uri $Uri -OutFile $To -UseBasicParsing -TimeoutSec 300
        } catch {
            throw "Could not download $Uri : $($_.Exception.Message)"
        }
    }

    # The tag has to be known before the first download, because both file names
    # carry it and the line the checksum is read from is keyed by the name. GitHub's
    # /releases/latest/download/<asset> shortcut cannot stand in for this: it needs
    # the full asset name too, and that name is the tag being looked for. So the tag
    # comes from the releases API instead, with a User-Agent (the API answers 403
    # without one) and a timeout.
    $tag = $Version
    if ($tag) {
        # v0.3.0 and 0.3.0 name the same release, and every file name carries the
        # tag with its v, so a pinned version is put in that shape before it is used.
        $tag = "v$($tag -replace '^[vV]', '')"
        if ($tag -notmatch '^v\d') {
            throw "Version '$Version' is not a release tag; it looks like v0.3.0."
        }
    }
    if (-not $tag) {
        $api = "https://api.github.com/repos/$repository/releases/latest"
        try {
            $release = Invoke-RestMethod -Uri $api -UseBasicParsing -TimeoutSec 30 `
                -Headers @{ 'User-Agent' = 'aivora-install' }
        } catch {
            throw "Could not ask the GitHub API for the latest Aivora Code release: $($_.Exception.Message)"
        }
        # StrictMode turns a missing property into a failure of its own, so the one
        # property this script depends on is named before it is read.
        if (-not ($release.PSObject.Properties.Name -contains 'tag_name')) {
            throw 'The GitHub API answered without a tag name for the latest release.'
        }
        $tag = $release.tag_name
    }
    if (-not $tag) {
        throw 'The latest Aivora Code release has no tag, so there is nothing to install.'
    }
    # The API's tag is used as it names the release, v and all; this only covers an
    # answer that left the v off, which the release names could not survive.
    if ($tag -notmatch '^v') { $tag = "v$tag" }

    $asset = "aivora-${tag}-x86_64-pc-windows-msvc.zip"
    $base = "https://github.com/$repository/releases/download/$tag"
    $zip = Join-Path $staging $asset
    $sums = Join-Path $staging $sumsName

    New-Item -ItemType Directory -Path $staging -Force | Out-Null
    try {
        Write-Host "Resolved $tag; downloading $asset"
        Save-ReleaseFile -Uri "$base/$asset" -To $zip
        Save-ReleaseFile -Uri "$base/$sumsName" -To $sums

        # The archive is checked before a single file is replaced. A truncated or
        # tampered download left in the directory every shell resolves `aivora` from
        # is worse than an install that failed and said why.
        $expected = $null
        foreach ($line in [System.IO.File]::ReadAllLines($sums)) {
            $fields = $line.Trim() -split '\s+'
            if ($fields.Count -lt 2) { continue }
            # The separator is two spaces, as the workflow writes it; a leading * on
            # the name is the other form a checksum file is allowed to take.
            if ($fields[1].TrimStart('*') -ine $asset) { continue }
            $expected = $fields[0].ToLowerInvariant()
            break
        }
        if (-not $expected) {
            throw "$sumsName has no line for $asset, so the download cannot be verified."
        }
        $actual = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $expected) {
            throw "$asset downloaded with SHA-256 $actual, but $sumsName records $expected, so nothing was installed."
        }
        Write-Host "SHA-256 of $asset matches $sumsName"

        New-Item -ItemType Directory -Path $bin -Force | Out-Null

        # A running image cannot be overwritten or deleted, but it can be renamed,
        # which is why an old binary in use is moved aside rather than removed: the
        # app deletes an aivora.exe.old it finds when it next starts.
        if (Test-Path -LiteralPath $exe) {
            $running = @(Get-Process -Name 'aivora' -ErrorAction SilentlyContinue).Count -gt 0
            if ($running) {
                $old = "$exe.old"
                if (Test-Path -LiteralPath $old) {
                    Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
                }
                try {
                    Move-Item -LiteralPath $exe -Destination $old -Force
                } catch {
                    throw "Could not move the running aivora.exe aside: $($_.Exception.Message). Close every aivora window and run this again."
                }
                Write-Host 'A running aivora was renamed to aivora.exe.old; the app removes that file the next time it starts.'
            }
        }

        # Only the one entry leaves the archive. bin is on the Path, and nothing that
        # is not a program belongs in a directory the shell searches.
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $archive = [System.IO.Compression.ZipFile]::OpenRead($zip)
        try {
            $entry = $archive.GetEntry('aivora.exe')
            if (-not $entry) {
                throw "$asset carries no aivora.exe at its root, so there is nothing to install."
            }
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $exe, $true)
        } finally {
            $archive.Dispose()
        }

        # Only the user Path is read and rewritten. The machine Path needs an
        # administrator, and an install that asks for one is not a per-user install;
        # writing it would also change the Path of every other account on the machine.
        #
        # Read through the registry rather than [Environment], because the two are not
        # the same value: .NET's reader hands back a REG_EXPAND_SZ already expanded, and
        # its writer stores a plain string. An entry another installer wrote as
        # %USERPROFILE%\tools would come back as this account's absolute path and stop
        # being a per-user entry at all. DoNotExpandEnvironmentNames with ExpandString
        # is the pair that leaves every other entry exactly as it was found.
        $current = ''
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        try {
            if ($key) {
                $stored = $key.GetValue('Path', $null,
                    [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
                if ($stored) { $current = [string] $stored }
            }
            $onPath = $false
            foreach ($segment in ($current -split ';')) {
                # Windows ignores case and a trailing separator in a directory name, so
                # the comparison has to as well, or a re-run would add a second copy.
                if ($segment.TrimEnd('\') -ieq $bin.TrimEnd('\')) { $onPath = $true; break }
            }
            if ($onPath) {
                Write-Host "$bin is already on your Path."
            } else {
                $updated = $bin
                if ($current.TrimEnd(';')) { $updated = $current.TrimEnd(';') + ';' + $bin }
                $key.SetValue('Path', $updated,
                    [Microsoft.Win32.RegistryValueKind]::ExpandString)
                Write-Host "Added $bin to your Path."
            }
        } finally {
            if ($key) { $key.Close() }
        }
        # This session's Path was read when the shell started, so it is patched here
        # too. Every other open shell keeps the copy it began with; a new terminal
        # reads the variable as it now stands.
        $sessionPath = $env:Path
        if (-not $sessionPath) { $sessionPath = '' }
        $inSession = $false
        foreach ($segment in ($sessionPath -split ';')) {
            if ($segment.TrimEnd('\') -ieq $bin.TrimEnd('\')) { $inSession = $true; break }
        }
        if (-not $inSession) {
            $patched = $bin
            if ($sessionPath.TrimEnd(';')) { $patched = $sessionPath.TrimEnd(';') + ';' + $bin }
            $env:Path = $patched
        }

        Write-Host ''
        Write-Host "Aivora Code $tag is installed in $bin"
        Write-Host 'No restart is needed: this terminal can resolve it now, and a new one will.'
        Write-Host 'Check the install with:'
        Write-Host '    aivora --version'
    } finally {
        Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
    }
}

try {
    Install-Aivora -Version $Version
} catch {
    # A failure is one readable sentence, never a trace: the script usually runs
    # through `iex` inside the caller's own session, where a stack of internal frames
    # is noise. `exit` is deliberately not called either, because it would close the
    # session the user is working in instead of ending the install.
    Write-Host ''
    Write-Host "Aivora Code was not installed. $($_.Exception.Message)" -ForegroundColor Red
}
