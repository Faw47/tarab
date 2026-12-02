$ErrorActionPreference = "Stop"

$requiredSecrets = @('WINDOWS_CERTIFICATE', 'WINDOWS_CERTIFICATE_PASSWORD', 'WINDOWS_TIMESTAMP_URL')
$missingSecrets = @($requiredSecrets | Where-Object {
  [string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable($_))
})
if ($missingSecrets.Count -gt 0) {
  Write-Output "::error::Missing Windows signing secrets: $($missingSecrets -join ', ')."
  throw 'Windows signing requires all configured secrets.'
}

$certificatePath = Join-Path $env:RUNNER_TEMP "tarab-release-certificate.pfx"
try {
  $certificateBytes = [Convert]::FromBase64String(($env:WINDOWS_CERTIFICATE -replace "\s", ""))
  [IO.File]::WriteAllBytes($certificatePath, $certificateBytes)
  $password = ConvertTo-SecureString $env:WINDOWS_CERTIFICATE_PASSWORD -AsPlainText -Force
  $certificate = Import-PfxCertificate `
    -FilePath $certificatePath `
    -CertStoreLocation "Cert:\CurrentUser\My" `
    -Password $password
  if ($null -eq $certificate -or [string]::IsNullOrWhiteSpace($certificate.Thumbprint)) {
    throw 'The certificate has no thumbprint.'
  }
} catch {
  Write-Output '::error::Windows signing certificate import failed. Check the configured PFX and password.'
  throw
} finally {
  if (Test-Path -LiteralPath $certificatePath) {
    Remove-Item -LiteralPath $certificatePath -Force
  }
}

$configuration = @{
  bundle = @{
    windows = @{
      allowDowngrades = $false
      certificateThumbprint = $certificate.Thumbprint
      digestAlgorithm = "sha256"
      timestampUrl = $env:WINDOWS_TIMESTAMP_URL
      tsp = $true
    }
  }
}

$configuration |
  ConvertTo-Json -Depth 5 |
  Set-Content "src-tauri/tauri.windows-signing.json" -Encoding utf8
