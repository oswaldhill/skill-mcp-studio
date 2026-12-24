param(
  [Parameter(Mandatory = $true)][string]$Path,
  [Parameter(Mandatory = $true)][string]$ExpectedThumbprint,
  [ValidateSet("internal", "public")][string]$Mode = "internal"
)

$ErrorActionPreference = "Stop"

if ($ExpectedThumbprint -notmatch '^[0-9A-Fa-f]{40}$') {
  throw "ExpectedThumbprint must be a 40-character hexadecimal certificate thumbprint"
}

$signature = Get-AuthenticodeSignature -FilePath $Path
if (-not $signature.SignerCertificate) {
  throw "missing Authenticode signer: $Path"
}
if ($signature.SignatureType -ne "Authenticode") {
  throw "unexpected signature type for $Path: $($signature.SignatureType)"
}
if ($signature.SignerCertificate.Thumbprint -ne $ExpectedThumbprint) {
  throw "Authenticode signer thumbprint mismatch for $Path: $($signature.SignerCertificate.Thumbprint)"
}

if ($Mode -eq "public") {
  if ($signature.Status -ne "Valid") {
    throw "public Authenticode signature is not OS-trusted for $Path ($($signature.Status))"
  }
} else {
  if ($signature.SignerCertificate.Subject -ne $signature.SignerCertificate.Issuer) {
    throw "internal Authenticode signer is not self-signed for $Path"
  }
  if ($signature.Status -notin @("Valid", "UnknownError", "NotTrusted")) {
    throw "internal Authenticode signature integrity failed for $Path ($($signature.Status))"
  }
}

Write-Output "Authenticode signature OK ($Mode): $Path ($($signature.Status))"
