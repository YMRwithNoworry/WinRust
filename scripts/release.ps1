# Publishes a GitHub release for this fork.
#   pwsh -File scripts\release.ps1 v0.2.0 [-Notes "text"]
# Rebuilds the bundled installer, commits pending changes, pushes the tag, and uploads WinRust.exe with its hash manifest.
param([Parameter(Mandatory)][string]$Version, [string]$Notes)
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
& "$PSScriptRoot\build-all.ps1"

$dir = Join-Path $env:TEMP "winrust-release-$Version"
if (Test-Path -LiteralPath $dir) { throw "release staging folder already exists: $dir" }
New-Item -ItemType Directory -Path $dir | Out-Null
$exe = Join-Path $dir 'WinRust.exe'
Copy-Item "$root\target\release\plugin-launcher.exe" $exe
$hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant()
$manifest = Join-Path $dir 'manifest.txt'
$lines = @('winrust-manifest 1', "version $Version", "$hash WinRust.exe")
[IO.File]::WriteAllText($manifest, ($lines -join [Environment]::NewLine) + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
$assets = @($exe, $manifest)

& "$PSScriptRoot\publish.ps1" -Message "Release $Version"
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
