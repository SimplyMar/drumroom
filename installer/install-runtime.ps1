param([switch]$Interactive, [switch]$CpuOnly, [string]$FailureFile)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = Split-Path -Parent $PSScriptRoot
$tools = Join-Path $root 'tools'
$logs = Join-Path $env:LOCALAPPDATA 'Drumroom'
New-Item -ItemType Directory -Force -Path $tools, $logs | Out-Null
Start-Transcript -Path (Join-Path $logs 'runtime-setup.log') -Append | Out-Null

$staging = Join-Path ([IO.Path]::GetTempPath()) ('drumroom-' + [guid]::NewGuid())
New-Item -ItemType Directory -Path $staging | Out-Null

function Install-Tool {
    param([string]$Url, [string]$Sha256, [string[]]$Files, [switch]$PythonPackage)
    $installedHash = Join-Path $tools ($Files[0] + '.source-sha256')
    if ((Test-Path -LiteralPath $installedHash) -and
        ((Get-Content -LiteralPath $installedHash -Raw).Trim() -ieq $Sha256) -and
        (@($Files | Where-Object { -not (Test-Path -LiteralPath (Join-Path $tools $_)) }).Count -eq 0)) {
        return
    }
    $name = [IO.Path]::GetFileName(([Uri]$Url).AbsolutePath)
    $download = Join-Path $staging $name
    Write-Host "Downloading $name"
    for ($attempt = 1; $attempt -le 2; $attempt++) {
        try {
            Invoke-WebRequest -Uri $Url -UseBasicParsing -OutFile $download -TimeoutSec 300
            break
        } catch {
            $status = [int]$_.Exception.Response.StatusCode
            if ($attempt -eq 2 -or ($status -ge 400 -and $status -lt 500 -and $status -notin 408,429)) {
                throw "Download of $name failed. $($_.Exception.Message)"
            }
            Write-Host "Download interrupted. Retrying $name once."
            Start-Sleep -Seconds 3
        }
    }
    $stream = [IO.File]::OpenRead($download)
    $hasher = [Security.Cryptography.SHA256]::Create()
    try {
        $actual = [BitConverter]::ToString($hasher.ComputeHash($stream)).Replace('-', '')
    } finally {
        $hasher.Dispose()
        $stream.Dispose()
    }
    if ($actual -ine $Sha256) {
        throw "Download checksum failed for $name."
    }
    if ($PythonPackage) {
        $unpacked = Join-Path $staging 'python'
        [IO.Compression.ZipFile]::ExtractToDirectory($download, $unpacked)
        $python = Join-Path $tools 'python'
        New-Item -ItemType Directory -Force -Path $python | Out-Null
        Copy-Item -Path (Join-Path $unpacked 'tools/*') -Destination $python -Recurse -Force
    } elseif ($name.EndsWith('.zip')) {
        $unpacked = Join-Path $staging ([IO.Path]::GetFileNameWithoutExtension($name))
        [IO.Compression.ZipFile]::ExtractToDirectory($download, $unpacked)
        foreach ($file in $Files) {
            $item = Get-ChildItem -LiteralPath $unpacked -Filter $file -File -Recurse | Select-Object -First 1
            if (-not $item) { throw "Missing $file in $name." }
            Copy-Item -LiteralPath $item.FullName -Destination (Join-Path $tools $file) -Force
        }
    } else {
        Move-Item -LiteralPath $download -Destination (Join-Path $tools $name) -Force
    }
    Set-Content -LiteralPath $installedHash -Value $Sha256 -Encoding Ascii
}

$exitCode = 0
try {
    Install-Tool 'https://github.com/astral-sh/uv/releases/download/0.12.24/uv-x86_64-pc-windows-msvc.zip' '7c38608c8a18ee137d748a1773053b07ec8f3a30fab49aebaa6f4e4efeceb019' @('uv.exe')
    Install-Tool 'https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip' 'b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd' @('ffmpeg.exe', 'ffprobe.exe')
    Install-Tool 'https://github.com/denoland/deno/releases/download/v2.9.8/deno-x86_64-pc-windows-msvc.zip' 'cba84b26e0df5ae7f74fc66b86a95b866872a86292ebd84fa1e959927edd93bf' @('deno.exe')
    Install-Tool 'https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.06/yt-dlp.exe' 'ac8abef21e2c2a6a341cff7969b05497aad40390b22beb5ab1bd1cdcf8792df5' @('yt-dlp.exe')
    Install-Tool 'https://api.nuget.org/v3-flatcontainer/python/3.12.10/python.3.12.10.nupkg' '0eb85c2dfccccf1b17352de4c397f69194035b7d37149eacc16f1147d93de3b8' @('python\python.exe') -PythonPackage

    $env:UV_HTTP_TIMEOUT = '180'
    $env:UV_HTTP_RETRIES = '2'
    $env:PYTHONUTF8 = '1'
    $env:PYTHONIOENCODING = 'utf-8'
    $env:PYTHONHOME = $null
    $env:PYTHONPATH = $null
    $env:Path = "$tools;$env:Path"
    $env:HF_HUB_ETAG_TIMEOUT = '30'
    $env:HF_HUB_DOWNLOAD_TIMEOUT = '60'
    $env:HF_HUB_DISABLE_XET = '1'
    $uv = Join-Path $tools 'uv.exe'
    $python = Join-Path $tools 'python\python.exe'
    $wheel = Join-Path $PSScriptRoot 'madmom-0.16.1-cp312-cp312-win_amd64.whl'
    & (Join-Path $root 'setup-worker.ps1') -Uv $uv -MadmomWheel $wheel -PythonVersion $python -CpuOnly:$CpuOnly
    Write-Host 'Local AI setup finished.'
} catch {
    $exitCode = 1
    $reason = $_.Exception.Message
    Write-Host $reason -ForegroundColor Red
    if ($FailureFile) {
        [IO.File]::WriteAllText($FailureFile, $reason, [Text.UTF8Encoding]::new($false))
    }
} finally {
    Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
    Stop-Transcript | Out-Null
}
if ($Interactive) { Read-Host 'Press Enter to close' | Out-Null }
exit $exitCode
