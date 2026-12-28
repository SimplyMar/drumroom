param([switch]$ModelsOnly, [string]$Uv = 'uv', [string]$MadmomWheel, [string]$PythonVersion = '3.12', [switch]$CpuOnly)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$python = 'worker/.venv/Scripts/python.exe'

function Invoke-Checked {
    param([string]$Stage, [string]$Executable, [string[]]$CommandArguments)
    Write-Host "Drumroom - $Stage"
    # Windows PowerShell treats progress on stderr as ErrorRecord objects.
    $ErrorActionPreference = 'Continue'
    $lastLine = ''
    if (-not (Get-Command $Executable -ErrorAction SilentlyContinue)) {
        throw "$Stage failed. Cannot find $Executable"
    }
    & $Executable @CommandArguments 2>&1 | ForEach-Object {
        $line = if ($_ -is [System.Management.Automation.ErrorRecord]) {
            $_.Exception.Message
        } else { [string]$_ }
        if ($line.Trim() -and $line.Trim() -ne 'System.Management.Automation.RemoteException') {
            $lastLine = $line.Trim()
            Write-Host $line
        }
    }
    if ($LASTEXITCODE -ne 0) {
        throw "$Stage failed (exit $LASTEXITCODE). $lastLine"
    }
}

function Install-Torch {
    param([string]$Variant)
    Invoke-Checked "PyTorch $Variant" $Uv @('pip','install','--python',$python,'--index',"https://download.pytorch.org/whl/$Variant","torch==2.6.0+$Variant","torchaudio==2.6.0+$Variant")
}

if (-not $ModelsOnly) {
    if (-not (Test-Path -LiteralPath $python)) {
        Invoke-Checked 'Python environment' $Uv @('venv', '--python', $PythonVersion, 'worker/.venv')
    }
    $gpu = $false
    if (-not $CpuOnly) {
        $smi = Join-Path $env:SystemRoot 'System32/nvidia-smi.exe'
        if (Test-Path -LiteralPath $smi) {
            try {
                $devices = & $smi -L 2>$null
                $gpu = ($LASTEXITCODE -eq 0 -and [bool]($devices -match '^GPU '))
            } catch {
                Write-Host 'NVIDIA detection unavailable. Using CPU packages.'
            }
        }
    }
    if ($gpu) {
        try {
            Install-Torch 'cu124'
        } catch {
            Write-Host "CUDA package unavailable. Trying the smaller CPU packages. $_"
            Install-Torch 'cpu'
        }
    } else {
        Install-Torch 'cpu'
    }
    Invoke-Checked 'Scientific packages' $Uv @('pip','install','--python',$python,'numpy==1.26.4','Cython==3.0.12','wheel','scipy<1.16')
    if ($MadmomWheel) {
        Invoke-Checked 'Beat analysis wheel' $Uv @('pip','install','--python',$python,'--no-deps',$MadmomWheel)
    }
    Invoke-Checked 'Audio dependencies' $Uv @('pip','install','--python',$python,'--no-build-isolation-package','madmom','-r','worker/requirements.txt')
}
Invoke-Checked 'Model download and verification' $python @('-u','worker/worker.py','setup')
