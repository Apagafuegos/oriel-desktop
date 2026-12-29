# Makes the package that lets Windows offer Oriel for passkeys, and signs it:
#   package.ps1 -Version 0.4.0 -Programs a.exe,b.exe -Output folder
# With ORIEL_WINDOWS_KEY (a .p12 in base64) and ORIEL_WINDOWS_PASSWORD, that is the key of Oriel.
# Without, it is one that nobody else has, which is enough to try the installer.
param([string]$Version, [string[]]$Programs, [string]$Output)
$ErrorActionPreference = 'Stop'

$kit = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\10.*\x64\makeappx.exe' |
  Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1 -ExpandProperty DirectoryName
function Run([string]$tool, [string[]]$with) {
  & "$kit\$tool.exe" @with | Out-Host
  if ($LASTEXITCODE) { throw "$tool failed" }
}

$Output = (New-Item -ItemType Directory -Force $Output).FullName
$folder = Join-Path $Output 'package'
Copy-Item -Recurse "$PSScriptRoot\package" $folder
$manifest = "$folder\AppxManifest.xml"
(Get-Content -Raw $manifest).Replace('VERSION.0', "$Version.0") | Set-Content -NoNewline $manifest

foreach ($program in $Programs) {
  Run mt '-nologo', "-inputresource:$program;#1", '-manifest', "$PSScriptRoot\identity.manifest", "-outputresource:$program;#1"
}

$key = Join-Path $Output 'key.p12'
$certificate = Join-Path $Output 'oriel.cer'
try {
  if ($env:ORIEL_WINDOWS_KEY) {
    [IO.File]::WriteAllBytes($key, [Convert]::FromBase64String($env:ORIEL_WINDOWS_KEY))
    $password = $env:ORIEL_WINDOWS_PASSWORD
    Copy-Item "$PSScriptRoot\oriel.cer" $certificate
  } elseif ($env:GITHUB_REF_TYPE -eq 'tag') {
    throw 'a release needs the key of Oriel'
  } else {
    $password = [guid]::NewGuid().ToString()
    $made = New-SelfSignedCertificate -Type Custom -Subject 'CN=Apagafuegos' -KeyUsage DigitalSignature `
      -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddDays(7) `
      -TextExtension '2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}'
    Export-PfxCertificate -Cert $made -FilePath $key -Password (ConvertTo-SecureString $password -AsPlainText -Force) | Out-Null
    Export-Certificate -Cert $made -FilePath $certificate | Out-Null
    Remove-Item "Cert:\CurrentUser\My\$($made.Thumbprint)"
  }
  Run makeappx 'pack', '/o', '/nv', '/d', $folder, '/p', "$Output\oriel.msix"
  Run signtool 'sign', '/q', '/fd', 'SHA256', '/f', $key, '/p', $password, "$Output\oriel.msix"
} finally {
  Remove-Item -Force -ErrorAction SilentlyContinue $key
}
# The installer trusts this certificate, so it has to be the one of the package.
$signer = (Get-AuthenticodeSignature -FilePath "$Output\oriel.msix").SignerCertificate.Thumbprint
$trusted = (Get-PfxCertificate -FilePath $certificate).Thumbprint
Write-Host "Signed by $signer, trusted is $trusted"
if (-not $trusted -or $signer -ne $trusted) { throw 'the certificate belongs to another key' }
[IO.File]::WriteAllText("$Output\thumbprint.txt", $trusted)
