; Aivora Code - the per-user Windows installer.
;
; The release workflow compiles this file with the tag and the binary it just built:
;
;   iscc /DMyAppVersion=0.3.0 /DSourceExe=<repo>\target\release\aivora.exe installer\aivora.iss
;
; Both defines are optional so the script also compiles by hand, with no arguments:
; the defaults are the version this file was written against and the binary a local
; release build leaves in target\release. The workflow installs the current Inno
; Setup 6 and compiles with its compiler; see .github/workflows/release.yml.

; Preprocessor directives start at the left margin, which is where the
; preprocessor looks for them.
#ifndef MyAppVersion
#define MyAppVersion "0.0.0"
#endif

#ifndef SourceExe
#define SourceExe "..\target\release\aivora.exe"
#endif

[Setup]
; The id is what ties an upgrade to the install it replaces and what the entry in
; Add or remove programs hangs off, so it must never change. The doubled brace at
; the front is how a literal { is written in this file.
AppId={{E0368165-A678-443E-B3BA-2DF967C49211}
AppName=Aivora Code
AppVersion={#MyAppVersion}
AppVerName=Aivora Code {#MyAppVersion}
AppPublisher=AivoraLab
AppPublisherURL=https://github.com/AivoraLab/aivora-code
AppUpdatesURL=https://github.com/AivoraLab/aivora-code/releases
; Per user from end to end: no administrator prompt, no machine-wide write, and the
; binary lands in the same directory scripts/install.ps1 uses, so either route
; upgrades what the other one installed. PrivilegesRequiredOverridesAllowed is left
; at its default, empty, and that is what forbids an administrative install: such a
; variant would write the machine Path instead, and the two copies would then
; disagree about which one the shell runs.
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Aivora\bin
; One per-user install has exactly one place to go, so the page that asks where it
; should go would only be a way to install a second copy somewhere PATH does not
; name.
DisableDirPage=yes
DefaultGroupName=Aivora Code
DisableProgramGroupPage=yes
; ChangesEnvironment makes Setup tell running programs that the environment changed,
; so the Path edit reaches everything started afterwards without a sign-out.
ChangesEnvironment=yes
; Relative to this file: the setup executable is written next to the archive and
; SHA256SUMS.txt at the repository root, where the release step picks it up. The tag
; in the name is the version with a leading v, which is what the release assets use.
OutputDir=..
OutputBaseFilename=aivora-v{#MyAppVersion}-x86_64-pc-windows-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; x64compatible is the Inno Setup 6.3 spelling of an x86-64 install, so building
; this file needs Inno Setup 6.3 or newer - the reason the workflow installs the
; current release instead of trusting whatever a runner image carries.
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayName=Aivora Code
UninstallDisplayIcon={app}\aivora.exe

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Files]
; The release binary is the whole payload. The zip keeps README.md and LICENSE for
; reading in place; {app} is a directory on the Path, and only a program belongs in
; one of those.
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "aivora.exe"; Flags: ignoreversion

[Icons]
; A Start menu entry and nothing else: this is a terminal program, so there is no
; file type to take over and no desktop icon that would explain anything.
Name: "{group}\Aivora Code"; Filename: "{app}\aivora.exe"; Comment: "Aivora Code {#MyAppVersion}"

[Run]
; Offered at the end of the wizard. skipifsilent keeps an unattended install, such
; as the one the release job could run, from opening a terminal on its own.
Filename: "{app}\aivora.exe"; Description: "Launch Aivora Code"; Flags: nowait postinstall skipifsilent

[Registry]
; The user Path, and only the user Path. {olddata} keeps every directory that was
; already there, expandsz keeps it the kind of value Windows itself writes, and the
; check keeps a second run from appending a second copy of the same directory.
;
; Two entries cover the profile that has no user Path at all: there {olddata} would
; be empty and would leave a stray leading separator, so that case writes {app} on
; its own. NeedsAddPath guards both, so they can never both fire.
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; \
    ValueData: "{app}"; Check: NeedsAddPath(ExpandConstant('{app}')) and (not HasUserPath)
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; \
    ValueData: "{olddata};{app}"; Check: NeedsAddPath(ExpandConstant('{app}')) and HasUserPath

[Code]
const
  EnvironmentKey = 'Environment';

// Windows compares directory names without case and ignores a trailing separator,
// so this does too: a second install has to recognize the entry the first one added
// and leave the Path untouched, and the uninstaller has to remove both copies of a
// directory that was added twice rather than only the one it happens to see first.
function SameDirectory(const A, B: string): Boolean;
var
  Left, Right: string;
begin
  Left := A;
  Right := B;
  while (Length(Left) > 3) and (Left[Length(Left)] = '\') do
    Delete(Left, Length(Left), 1);
  while (Length(Right) > 3) and (Right[Length(Right)] = '\') do
    Delete(Right, Length(Right), 1);
  Result := CompareText(Left, Right) = 0;
end;

function OnPath(const PathValue, Directory: string): Boolean;
var
  Rest, Item: string;
  Sep: Integer;
begin
  Result := False;
  Rest := PathValue;
  while Rest <> '' do
  begin
    Sep := Pos(';', Rest);
    if Sep = 0 then
    begin
      Item := Rest;
      Rest := '';
    end
    else
    begin
      Item := Copy(Rest, 1, Sep - 1);
      Rest := Copy(Rest, Sep + 1, Length(Rest) - Sep);
    end;
    if (Item <> '') and SameDirectory(Item, Directory) then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

// A profile that has never had a user Path is a different case from one whose Path
// exists: the first needs the directory on its own, the second appends to what is
// already there.
function HasUserPath: Boolean;
var
  Current: string;
begin
  Result := RegQueryStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Current) and (Current <> '');
end;

function NeedsAddPath(const Directory: string): Boolean;
var
  Current: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Current) then
  begin
    Result := True;
    Exit;
  end;
  Result := not OnPath(Current, Directory);
end;

// Every item of the value survives as it stands, in the order it was in, except the
// ones naming this directory. Empty items are kept: an empty segment means the same
// thing to Windows whether it is left alone or rewritten, and rewriting it is one
// more change the uninstaller does not need to make to somebody else's Path.
function PathWithout(const PathValue, Directory: string): string;
var
  Rest, Item: string;
  Sep: Integer;
  First: Boolean;
begin
  Result := '';
  Rest := PathValue;
  First := True;
  while Rest <> '' do
  begin
    Sep := Pos(';', Rest);
    if Sep = 0 then
    begin
      Item := Rest;
      Rest := '';
    end
    else
    begin
      Item := Copy(Rest, 1, Sep - 1);
      Rest := Copy(Rest, Sep + 1, Length(Rest) - Sep);
    end;
    if not SameDirectory(Item, Directory) then
    begin
      if First then
      begin
        Result := Item;
        First := False;
      end
      else
        Result := Result + ';' + Item;
    end;
  end;
end;

procedure RemoveFromUserPath(const Directory: string);
var
  Current, Updated: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Current) then
    Exit;
  Updated := PathWithout(Current, Directory);
  // A value this uninstaller would not change is not written back, so an install
  // already gone leaves the registry exactly as it found it.
  if Updated = Current then
    Exit;
  // The value comes back from RegQueryStringValue as stored, so a segment another
  // program wrote unexpanded, a %USERPROFILE% say, is written back unexpanded.
  RegWriteExpandStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Updated);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  // usPostUninstall, not usUninstall: the uninstaller has finished its own work by
  // then, and the entry is removed by comparing text rather than by looking at the
  // disk, so it goes even when {app} itself survives - because a file in it could
  // not be deleted, or because something else was left there.
  if CurUninstallStep = usPostUninstall then
    RemoveFromUserPath(ExpandConstant('{app}'));
end;
