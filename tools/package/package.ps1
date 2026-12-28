# Builds the zip that people download, and its checksum: tools\package\package.ps1 [-Target <folder>]
# Needs cargo-about (cargo install cargo-about --locked).
param([string]$Target = "$PSScriptRoot\..\..\target\package")

$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\..\.."

function Invoke-Tool([scriptblock]$Tool) {
    & $Tool
    if ($LASTEXITCODE -ne 0) { throw "$Tool failed" }
}

$metadata = Invoke-Tool { cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc } | ConvertFrom-Json
$version = ($metadata.packages | Where-Object name -eq 'armalivery-reforger').version
$name = "ArmaLiveryReforger-$version-windows-x64"
New-Item $Target -ItemType Directory -Force | Out-Null
$Target = (Resolve-Path $Target).Path
$folder = "$Target\$name"
if (Test-Path $folder) { Remove-Item $folder -Recurse }
New-Item $folder -ItemType Directory | Out-Null

# The C runtime goes into the program, as not every PC has it. Paths of whoever builds it stay out.
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$flags = @('-C', 'target-feature=+crt-static')
$flags += @("$cargo=cargo", "$PWD=armalivery-reforger", "$Target=target") | ForEach-Object { "--remap-path-prefix=$_" }
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
Invoke-Tool { cargo build --release --locked --package armalivery-reforger --target-dir $Target }
Copy-Item "$Target\release\armalivery-reforger.exe", LICENSE-MIT, LICENSE-APACHE, NOTICE $folder
# the credits for the shared crates
$shared = Split-Path ($metadata.packages | Where-Object name -eq 'paint-core').manifest_path
Copy-Item "$shared\..\..\NOTICE" "$folder\NOTICE-ARMALIVERY"

$licences = "$folder\THIRD-PARTY-LICENCES.txt"
Invoke-Tool { cargo about generate --locked --fail --workspace --config tools\package\about.toml --output-file $licences tools\package\about.hbs }
$fonts = Split-Path ($metadata.packages | Where-Object name -eq 'epaint_default_fonts').manifest_path
$texts = Get-ChildItem "$fonts\fonts" -Filter *.txt
if (-not $texts) { throw "no font licences in $fonts" }
$rule = '=' * 80
$more = foreach ($text in $texts) { $rule; "Font: $($text.BaseName)"; ''; [IO.File]::ReadAllText($text.FullName); '' }
$more += $rule, 'The Rust standard library: see RUST-STANDARD-LIBRARY.html'
[IO.File]::AppendAllText($licences, ($more -join "`n") + "`n")
Copy-Item "$(Invoke-Tool { rustc --print sysroot })\share\doc\rust\COPYRIGHT-library.html" "$folder\RUST-STANDARD-LIBRARY.html"

$zip = "$Target\$name.zip"
Compress-Archive $folder $zip -Force
$checksum = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
[IO.File]::WriteAllText("$zip.sha256", "$checksum  $name.zip`n")
Write-Output "$zip"
