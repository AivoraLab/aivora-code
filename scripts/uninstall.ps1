#Requires -Version 5.1
<#
.SYNOPSIS
    Uninstalls Aivora Code on Windows, per user, without elevation.

.DESCRIPTION
    One line, in any Windows PowerShell 5.1 or PowerShell 7 prompt:

        irm https://aivoralab.tech/uninstall.ps1 | iex

    The script hands the work it can only guess at to the binary itself: when it can
    find aivora.exe, it runs `aivora uninstall --yes`, which is the command that
    knows whether a setup executable installed this copy and can schedule the
    deletion of a file Windows will not let anything delete while it runs. What is
    left is the fallback for a copy that is already gone: aivora.exe and
    aivora.exe.old are deleted, %LOCALAPPDATA%\Aivora\bin leaves the user Path, and
    nothing outside the two Aivora directories is touched. The config, the sessions,
    the skills and the hooks in %USERPROFILE%\.aivora stay unless -Purge asks for
    them, because an install that is being replaced is not an install that is being
    forgotten; the whole thing is safe to run twice.

.PARAMETER Purge
    Delete %USERPROFILE%\.aivora as well: the config file, the session database,
    skills and hooks. Without it they stay behind for the next install.
#>
[CmdletBinding()]
param(
    [switch] $Purge
)

# The work sits inside one function on purpose. A script that arrives through `iex`
# runs in the caller's own session: a preference it sets at the top level would
# outlive the uninstall, and a bare `return` would leave whatever called it. Inside a
# function both stay where they belong, and the closing call below is the only thing
# the session sees.
function Uninstall-Aivora {
    [CmdletBinding()]
    param(
        [switch] $Purge
    )

    Set-StrictMode -Version Latest
    $ErrorActionPreference = 'Stop'

    if (-not $env:LOCALAPPDATA) {
        throw 'LOCALAPPDATA is not set, so there is no per-user directory to remove.'
    }
    $root = Join-Path $env:LOCALAPPDATA 'Aivora'
    $bin = Join-Path $root 'bin'
    $exe = Join-Path $bin 'aivora.exe'
    # The updater renames the image it replaced aside rather than deleting it, because
    # a running program cannot delete itself. It survives the update that made it and
    # is removed here, or by the app on its next start.
    $old = "$exe.old"

    # A binary on the Path is the one to ask, whatever directory it is in; the install
    # directory is where an install puts it. Neither being there is not a failure: the
    # Path entry and the files outlive a binary somebody deleted by hand, and both are
    # dealt with below either way.
    $aivora = $null
    $found = Get-Command -Name 'aivora.exe' -CommandType Application -ErrorAction SilentlyContinue
    if ($found) { $aivora = $found.Path }
    if (-not $aivora -and (Test-Path -LiteralPath $exe)) { $aivora = $exe }

    if ($aivora) {
        # --yes because this script is the answer to that question: it was asked for by
        # name, and a prompt drawn from inside `iex` would be asking a command line that
        # is already running. Whatever the command reports, the steps below still run:
        # a refusal that left the Path and the files in place would be the one outcome
        # a one-line uninstall cannot afford.
        $arguments = @('uninstall', '--yes')
        if ($Purge) { $arguments += '--purge' }
        Write-Host "Running $aivora $($arguments -join ' ')"
        & $aivora @arguments
        if ($LASTEXITCODE -ne 0) {
            Write-Host "aivora uninstall exited with $LASTEXITCODE; finishing by hand."
        }
    } else {
        Write-Host 'No aivora.exe was found, so this is a cleanup of what an install leaves behind.'
    }

    # Only the user Path is read and rewritten. The machine Path needs an administrator,
    # and this install never wrote it; rewriting it would change the Path of every other
    # account on the machine.
    #
    # The registry is read and written as the value Windows itself stores, an
    # expandable string, so a segment another program left as a variable - a
    # %USERPROFILE%, say - is still a variable afterwards. Every entry nobody asked
    # about is kept exactly as it was, empty ones included: Windows gives those the
    # same meaning either way, and rewriting one would be a change this script has no
    # reason to make.
    # DoNotExpandEnvironmentNames because the value has to go back as it was stored:
    # without the option, .NET hands over every %USERPROFILE% already replaced by this
    # account's directory, and writing that back would turn one program's variable
    # into one account's literal path.
    $current = ''
    $environment = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    if ($environment) {
        $stored = $environment.GetValue('Path', $null,
            [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        if ($null -ne $stored) { $current = [string]$stored }
        $environment.Close()
    }
    $kept = New-Object System.Collections.Generic.List[string]
    $removed = $false
    foreach ($segment in ([string]$current -split ';')) {
        # Windows ignores case and a trailing separator in a directory name, so the
        # comparison has to as well, or a directory written by another install run in
        # another shape would stay on the Path for ever.
        if ($segment.TrimEnd('\') -ieq $bin.TrimEnd('\')) { $removed = $true; continue }
        $kept.Add($segment)
    }
    if ($removed) {
        # ExpandString, the kind Windows itself stores: written back as a plain string,
        # every %VAR% segment on somebody's Path would become a literal that resolves
        # nowhere.
        $environment = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        if ($environment) {
            try {
                $environment.SetValue('Path', ($kept -join ';'),
                    [Microsoft.Win32.RegistryValueKind]::ExpandString)
            } finally {
                $environment.Close()
            }
        }
        Write-Host "Removed $bin from your Path."
    } else {
        Write-Host "$bin is not on your Path."
    }

    # The deletion is attempted here and tolerated when it fails: a running image cannot
    # be deleted, and the app itself schedules this file's removal when it is asked to
    # uninstall. A file that is still held goes when whatever holds it exits, so a
    # sentence is more use than an error.
    foreach ($file in @($exe, $old)) {
        if (-not (Test-Path -LiteralPath $file)) { continue }
        try {
            Remove-Item -LiteralPath $file -Force
            Write-Host "Deleted $file."
        } catch {
            Write-Host "$file is still in use; it will go when the program holding it exits."
        }
    }

    # A directory that held nothing but this program is what makes an uninstalled copy
    # still look installed. Only an empty one goes, so a file somebody left in there is
    # never taken as part of somebody else's install.
    foreach ($directory in @($bin, $root)) {
        if (-not (Test-Path -LiteralPath $directory)) { continue }
        if (@(Get-ChildItem -LiteralPath $directory -Force).Count -gt 0) { continue }
        Remove-Item -LiteralPath $directory -Force -ErrorAction SilentlyContinue
        Write-Host "Deleted $directory."
    }

    # The state directory is the one thing -Purge is about: it holds the config, the
    # session database, the skills and the hooks. AIVORA_HOME is honoured because the
    # app reads it, so a state directory that lives elsewhere is the one this flag means.
    $state = Join-Path $env:USERPROFILE '.aivora'
    if ($env:AIVORA_HOME) { $state = $env:AIVORA_HOME }
    if ($Purge) {
        if (Test-Path -LiteralPath $state) {
            Remove-Item -LiteralPath $state -Recurse -Force
            Write-Host "Deleted $state, with the config and the sessions in it."
        } else {
            Write-Host "$state was not there, so there was no data to remove."
        }
    } else {
        Write-Host "Kept $state; run this again with -Purge to remove it too."
    }

    Write-Host ''
    Write-Host 'Aivora Code is uninstalled. A terminal that is already open keeps the Path it'
    Write-Host 'started with; a new one will not see the directory any more.'
}

try {
    Uninstall-Aivora -Purge:$Purge
} catch {
    # A failure is one readable sentence, never a trace: the script usually runs through
    # `iex` inside the caller's own session, where a stack of internal frames is noise.
    # `exit` is deliberately not called either, because it would close the session the
    # user is working in instead of ending the uninstall.
    Write-Host ''
    Write-Host "Aivora Code was not uninstalled completely. $($_.Exception.Message)" -ForegroundColor Red
}
