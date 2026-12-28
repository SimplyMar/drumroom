# Build Windows Setup

Use Inno Setup 6.7, Rust MSVC, and a 64-bit CPython 3.12 developer environment. Run the root [source setup](../README.md#build-from-source) first. The installer needs a Windows CPython 3.12 madmom 0.16.1 wheel to avoid compiling extensions on the installer's machine. Find the original wheel in the uv build cache after source setup, or build one from the PyPI source distribution with Python 3.12, NumPy 1.26.4, Cython 3.0.12, wheel, setuptools, and MSVC.

From the repo root, supply the path to the original wheel:

~~~powershell
cargo build --release --locked
$version = '0.4.1'
$build = (Resolve-Path 'target/release').Path
$wheelName = 'madmom-0.16.1-cp312-cp312-win_amd64.whl'
$original = (rg --files (uv cache dir) -g $wheelName | Select-Object -First 1)
$license = Join-Path $build 'madmom-license.txt'
Invoke-WebRequest 'https://raw.githubusercontent.com/CPJKU/madmom/v0.16.1/LICENSE' -OutFile $license
& worker/.venv/Scripts/python.exe installer/prepare-madmom.py $original $license (Join-Path $build $wheelName)
& ISCC.exe "/DAppVersion=$version" "/DBuildDir=$build" installer/Drumroom.iss
~~~

The Setup.exe is written to `installer/Output`. Release checks should cover a clean full install, importing a local file, reopening an existing session with playback-only setup, and uninstalling. Compute the SHA-256 after the installer is finalized. The Git tag should point to the exact source used to build the installer.

The repacked madmom wheel includes the upstream code license and omits pretrained data. Drumroom uses the wheel for spectrogram utilities. Other model and runtime packages are downloaded from their upstream sources during setup and have their own terms. The installer records the expected SHA-256 of every downloaded media tool archive in [install-runtime.ps1](install-runtime.ps1).
