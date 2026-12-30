param(
    [string]$Example = 'yaul-showcase',
    [switch]$RebuildImage,
    [switch]$Run,
    [switch]$Disasm
)

$ErrorActionPreference = 'Stop'
$ImageName = 'segasaturn-rust-toolchain'
$VolumeName = 'segasaturn-cargo-cache'
$ProjectRoot = $PSScriptRoot

$needBuild = $RebuildImage
if (-not $needBuild) {
    docker image inspect $ImageName *> $null
    if ($LASTEXITCODE -ne 0) {
        $needBuild = $true
    }
}

if ($needBuild) {
    Write-Host "Building Docker toolchain image '$ImageName'..." -ForegroundColor Cyan
    docker build -t $ImageName -f "$ProjectRoot\docker\Dockerfile" $ProjectRoot
    if ($LASTEXITCODE -ne 0) {
        throw "Docker image build failed with exit code $LASTEXITCODE"
    }
}

Write-Host "Compiling Sega Saturn Rust example '$Example' inside Docker..." -ForegroundColor Cyan
docker run --rm `
    -v "${ProjectRoot}:/workspace" `
    -v "${VolumeName}:/root/.cargo/registry" `
    $ImageName $Example
if ($LASTEXITCODE -ne 0) {
    throw "Saturn build failed with exit code $LASTEXITCODE"
}

if ($Disasm) {
    Write-Host "Disassembling out/$Example.elf..." -ForegroundColor Cyan
    docker run --rm --entrypoint sh -v "${ProjectRoot}:/workspace" $ImageName `
        -c "sh2eb-elf-objdump -d /workspace/out/$Example.elf > /workspace/out/$Example.asm && head -n 80 /workspace/out/$Example.asm"
    if ($LASTEXITCODE -ne 0) {
        throw "Disassembly failed with exit code $LASTEXITCODE"
    }
}

if ($Run) {
    $cue = Join-Path $ProjectRoot "out\$Example.cue"
    $mednafen = (Get-Command mednafen -ErrorAction Stop).Source
    Write-Host "Launching Mednafen: $cue" -ForegroundColor Green
    & $mednafen -ss.region_autodetect 0 -ss.region_default jp $cue
}
