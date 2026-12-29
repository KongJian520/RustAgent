$ErrorActionPreference = "Stop"

function Invoke-Step {
    param(
        [string]$Label,
        [scriptblock]$Command
    )
    Write-Host "==> $Label" -ForegroundColor Cyan
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "Step failed ($LASTEXITCODE): $Label"
    }
}

Invoke-Step "Rust fmt check" { cargo fmt --all -- --check }
Invoke-Step "Rust clippy" { cargo clippy --workspace --all-targets -- -D warnings }
Invoke-Step "Rust test" { cargo test --workspace }
Invoke-Step "Web lint" { pnpm --dir web lint }
Invoke-Step "Web typecheck" { pnpm --dir web typecheck }
Invoke-Step "Web test" { pnpm --dir web test }
Invoke-Step "Web build" { pnpm --dir web build }

Write-Host "All checks passed." -ForegroundColor Green
