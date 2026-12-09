# Builds the distribution zip: dist\Alt-Hub-<version>.zip
# The build maps this PC's folders (user name, repository path) to neutral names, then checks
# that none of them is left in the executables before zipping.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$ver = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE ".rustup" }

# One flag per entry, separated by 0x1F, so paths with spaces stay whole.
$flags = @(
  "--remap-path-prefix=$cargoHome=cargo",
  "--remap-path-prefix=$rustupHome=rustup",
  "--remap-path-prefix=$root=alt-hub",
  "--remap-path-prefix=$($env:USERPROFILE)=home"
)
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1F
cargo build --release --target-dir target\dist
if ($LASTEXITCODE -ne 0) { throw "ビルドに失敗しました" }

$bin = Join-Path $root "target\dist\release"
$names = @("ahub.exe", "ahubd.exe", "ahub-ui.exe")
$latin1 = [System.Text.Encoding]::GetEncoding(28591)
$needles = @($env:USERNAME, $env:USERPROFILE, $root) | Where-Object { $_ }
foreach ($n in $names) {
  $hay = $latin1.GetString([System.IO.File]::ReadAllBytes((Join-Path $bin $n)))
  # The public repository's address (update check) is meant to be there; nothing else may.
  $hay = [regex]::Replace($hay, "github\.com/(repos/)?sdigo-tech/AltHub/", "", "IgnoreCase")
  foreach ($needle in $needles) {
    # The name as UTF-8 and as UTF-16, compared without case.
    foreach ($enc in @([System.Text.Encoding]::UTF8, [System.Text.Encoding]::Unicode)) {
      $pattern = $latin1.GetString($enc.GetBytes($needle))
      if ($hay.IndexOf($pattern, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
        throw "$n にこの PC の名前が残っています（$needle）。zip は作りません"
      }
    }
  }
}

$name = "Alt-Hub-$ver"
$stage = Join-Path $root "dist\$name"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
foreach ($n in $names) { Copy-Item (Join-Path $bin $n) $stage }
Copy-Item (Join-Path $root "dist-files\*") $stage
Copy-Item (Join-Path $root "LICENSE.md") $stage
$zip = Join-Path $root "dist\$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
# Entries with "/" (Compress-Archive in Windows PowerShell 5.1 writes "\", which other tools misread).
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::Open($zip, "Create")
try {
  foreach ($f in Get-ChildItem $stage -File) {
    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $f.FullName, "$name/$($f.Name)") | Out-Null
  }
} finally { $archive.Dispose() }
Write-Output "できました：$zip"
