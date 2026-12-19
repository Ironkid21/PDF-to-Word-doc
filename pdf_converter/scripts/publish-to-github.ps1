param(
    [Parameter(Mandatory = $true)]
    [string]$RemoteUrl
)
$ErrorActionPreference = 'Stop'
if (-not (Get-Command git -ErrorAction SilentlyContinue)) { throw 'Git was not found. Install Git for Windows first.' }
if (-not (Test-Path '.git')) { git init }
git add .
git commit -m "Initial Rust PDF Converter application foundation"
if ($LASTEXITCODE -ne 0) { throw 'Git commit failed. Check Git identity and repository status.' }
$existing = git remote get-url origin 2>$null
if ($LASTEXITCODE -eq 0) { git remote set-url origin $RemoteUrl } else { git remote add origin $RemoteUrl }
git branch -M main
git push -u origin main
if ($LASTEXITCODE -ne 0) { throw 'Push failed. Check the remote URL and GitHub authentication.' }
Write-Host 'Project pushed to GitHub.' -ForegroundColor Green
