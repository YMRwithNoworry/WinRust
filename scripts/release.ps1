# Publishes a GitHub release for this fork.
#   pwsh -File scripts\release.ps1 v0.2.0 [-Notes "text"]
# Rebuilds the installer, commits its version, pushes the tag, and uploads WinRust.exe with its hash manifest.
# CI may pass -SkipBuild -LocalOnly to publish its tested build without pushing a commit to main.
param(
    [Parameter(Mandatory)][string]$Version,
    [string]$Notes,
    [switch]$SkipBuild,
    [switch]$LocalOnly
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$repo = 'YMRwithNoworry/WinRust'
Set-Location $root
if ($Version -notmatch '^v\d+\.\d+\.\d+$') { throw 'version must look like v0.2.0' }

$origin = git remote get-url origin
if ($LASTEXITCODE -or $origin -notmatch 'github\.com[/:]YMRwithNoworry/WinRust(?:\.git)?$') {
    throw "origin must point to $repo"
}

# The installer displays its own version and uses it to compare with the latest release.
$toml = Get-Content "$root\Cargo.toml" -Raw
$toml = [regex]::Replace($toml, '(?m)^version = "[^"]*"', ('version = "{0}"' -f $Version.TrimStart('v')), 1)
[IO.File]::WriteAllText("$root\Cargo.toml", $toml)

if ($SkipBuild) {
    if (-not (Test-Path -LiteralPath "$root\target\release\plugin-launcher.exe")) {
        throw 'the release executable is missing; build the project first or omit -SkipBuild'
    }
} else {
    & "$PSScriptRoot\build-all.ps1"
}

$dir = Join-Path $env:TEMP ("winrust-release-{0}-{1}" -f $Version, [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $dir | Out-Null
$exe = Join-Path $dir 'WinRust.exe'
Copy-Item "$root\target\release\plugin-launcher.exe" $exe
$hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant()
$manifest = Join-Path $dir 'manifest.txt'
$lines = @('winrust-manifest 1', "version $Version", "$hash WinRust.exe")
[IO.File]::WriteAllText($manifest, ($lines -join [Environment]::NewLine) + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
$assets = @($exe, $manifest)

if ($LocalOnly) {
    git add -- Cargo.toml Cargo.lock
    if ($LASTEXITCODE) { throw 'could not stage the release version files' }
    git diff --cached --quiet
    if ($LASTEXITCODE -eq 0) { throw 'the release version did not change any tracked files' }
    if ($LASTEXITCODE -ne 1) { throw 'could not inspect staged release files' }
    git commit -m "Release $Version"
    if ($LASTEXITCODE) { throw 'could not commit the release version' }
} else {
    & "$PSScriptRoot\publish.ps1" -Message "Release $Version"
    if ($LASTEXITCODE) { throw 'publish.ps1 failed' }
}

if (git tag --list $Version) { throw "tag already exists: $Version" }
git tag $Version
if ($LASTEXITCODE) { throw "could not create tag $Version" }
git push origin $Version
if ($LASTEXITCODE) { throw "could not push tag $Version" }

if ($Notes) {
    $notesFile = Join-Path $dir 'release-notes.md'
    [IO.File]::WriteAllText($notesFile, $Notes, [Text.UTF8Encoding]::new($false))
    gh release create $Version @assets --repo $repo --title "WinRust $Version" --notes-file $notesFile
} else {
    gh release create $Version @assets --repo $repo --title "WinRust $Version" --generate-notes
}
if ($LASTEXITCODE) { throw "gh release create failed for $Version" }
