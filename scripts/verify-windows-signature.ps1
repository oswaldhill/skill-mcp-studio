param(
  [Parameter(Mandatory = $true)]
  [string]$ArtifactPath,
  [ValidateSet("internal", "public")]
  [string]$Mode = "internal",
  [string]$ExpectedThumbprint = ""
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $ArtifactPath -PathType Leaf)) {
  throw "Authenticode artifact not found: $ArtifactPath"
}

$signature = Get-AuthenticodeSignature -FilePath $ArtifactPath
if ([string]$signature.SignatureType -ne "Authenticode") {
  throw "missing Authenticode signature: $ArtifactPath ($($signature.SignatureType))"
}

$certificate = $signature.SignerCertificate
if ($null -eq $certificate) {
  throw "Authenticode signer certificate is missing: $ArtifactPath"
}

$subjectBytes = [Convert]::ToBase64String($certificate.SubjectName.RawData)
$issuerBytes = [Convert]::ToBase64String($certificate.IssuerName.RawData)
$selfSigned = $subjectBytes -eq $issuerBytes

if ($Mode -eq "internal") {
  if (-not $selfSigned) {
    throw "internal Authenticode signer must be self-signed: $ArtifactPath"
  }
  $allowedStatuses = @("Valid", "UnknownError", "NotTrusted")
  if ($allowedStatuses -notcontains [string]$signature.Status) {
    throw "invalid internal Authenticode signature: $ArtifactPath ($($signature.Status): $($signature.StatusMessage))"
  }
} else {
  if ([string]$signature.Status -ne "Valid") {
    throw "public Authenticode signature is not trusted: $ArtifactPath ($($signature.Status): $($signature.StatusMessage))"
  }
}

if (-not [string]::IsNullOrWhiteSpace($ExpectedThumbprint)) {
  $expected = $ExpectedThumbprint.Replace(" ", "").ToUpperInvariant()
  if ($expected -notmatch '^[0-9A-F]{40}$') {
    throw "ExpectedThumbprint must be a 40-character hex SHA-1 thumbprint"
  }
  if ([string]$certificate.Thumbprint -ne $expected) {
    throw "Authenticode signer thumbprint mismatch: $ArtifactPath (expected $expected, actual $($certificate.Thumbprint))"
  }
}

[pscustomobject]@{
  artifact = (Resolve-Path -LiteralPath $ArtifactPath).Path
  mode = $Mode
  status = [string]$signature.Status
  status_message = [string]$signature.StatusMessage
  self_signed = $selfSigned
  subject = [string]$certificate.Subject
  issuer = [string]$certificate.Issuer
  thumbprint = [string]$certificate.Thumbprint
  timestamp_thumbprint = if ($null -ne $signature.TimeStamperCertificate) { [string]$signature.TimeStamperCertificate.Thumbprint } else { "" }
}
