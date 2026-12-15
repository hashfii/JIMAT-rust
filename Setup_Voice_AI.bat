@echo off
setlocal EnableExtensions EnableDelayedExpansion
chcp 65001 >nul
title JIMAT STUDIO Rust - Setup AI Voice Over (1-Klik)

set "PYTHONIOENCODING=utf-8"
set "PYTHONUTF8=1"

for %%I in ("%~dp0.") do set "ROOT_DIR=%%~fI"
set "APP_DIR=%ROOT_DIR%\app"
set "VENV_DIR=%APP_DIR%\.venv"
set "VENV_PY=%VENV_DIR%\Scripts\python.exe"
set "REQ_FILE=%APP_DIR%\requirements_voice.txt"
if not exist "%REQ_FILE%" set "REQ_FILE=%APP_DIR%\requirements.txt"

set "DRY_RUN=0"
set "NO_PAUSE=0"
:parse_args
if "%~1"=="" goto :args_done
if /i "%~1"=="--dry-run" set "DRY_RUN=1"
if /i "%~1"=="--check" set "DRY_RUN=1"
if /i "%~1"=="--no-pause" set "NO_PAUSE=1"
if /i "%~1"=="--unattended" set "NO_PAUSE=1"
shift
goto :parse_args
:args_done

echo.
echo ============================================================================
echo          JIMAT STUDIO RUST - SETUP AI VOICE OVER (1-KLIK OTOMATIS)
echo ============================================================================
echo  Folder JIMAT : "%ROOT_DIR%"
if "%DRY_RUN%"=="1" (
    echo  Mode         : DRY-RUN / CHECK ONLY ^(tidak ada file yang diubah/diunduh^)
) else (
    echo  Mode         : INSTALASI VOICE AI ^(VoxCPM2 + PyTorch + Edge-TTS^)
    echo  Info         : Unduhan awal +/- 2-3 GB ^(tergantung GPU CUDA / CPU^).
    echo                 Tab 1, Tab 2, dan Tab 4 sudah jalan tanpa setup ini.
)
echo ============================================================================
echo.

REM ============================================================================
REM [1/4] PYTHON 3.12 (64-BIT)
REM ============================================================================
echo [1/4] Memeriksa Python 3.12 ^(64-bit^)...
echo   [INFO] VoxCPM2 mewajibkan Python 3.12 ^(side-by-side aman dengan versi lain^).
call :detect_python312
if defined PY312_EXE (
    echo   [OK] Python 3.12 terdeteksi: %PY312_VER%
    echo        Lokasi: "%PY312_EXE%"
    goto :step1_done
)

if "%DRY_RUN%"=="1" (
    echo   [PLAN] Python 3.12 ^(64-bit^) belum terpasang.
    echo          Saat setup dijalankan, akan dipasang otomatis via winget
    echo          ^(Python.Python.3.12^) atau installer resmi python.org.
    goto :step1_done
)

echo   [INFO] Python 3.12 ^(64-bit^) belum ditemukan. Memulai instalasi otomatis...
where winget >nul 2>&1
if errorlevel 1 goto :install_python_direct
echo   [..] Menginstall Python 3.12 via winget...
winget install --id Python.Python.3.12 -e --accept-package-agreements --accept-source-agreements
call :detect_python312
if defined PY312_EXE (
    echo   [OK] Python 3.12 berhasil dipasang: !PY312_VER!
    echo        Lokasi: "!PY312_EXE!"
    goto :step1_done
)

:install_python_direct
echo   [..] Mengunduh installer resmi Python 3.12.10 ^(64-bit^)...
set "PY_INST=%TEMP%\jimat_python312.exe"
if exist "%PY_INST%" del /f /q "%PY_INST%" >nul 2>&1
curl.exe -L -f --progress-bar -o "%PY_INST%" "https://www.python.org/ftp/python/3.12.10/python-3.12.10-amd64.exe"
if not errorlevel 1 if exist "%PY_INST%" (
    echo   [..] Memasang Python 3.12.10 ^(mohon tunggu sebentar^)...
    "%PY_INST%" /passive InstallAllUsers=0 PrependPath=1 Include_launcher=1 Include_pip=1
    del /f /q "%PY_INST%" >nul 2>&1
    call :detect_python312
)

if defined PY312_EXE (
    echo   [OK] Python 3.12 berhasil dipasang: !PY312_VER!
    echo        Lokasi: "!PY312_EXE!"
    goto :step1_done
)

echo.
echo   [ERROR] Gagal memasang Python 3.12 ^(64-bit^) secara otomatis.
echo   Solusi manual:
echo     1. Unduh Python 3.12.10 ^(Windows installer 64-bit^) di:
echo        https://www.python.org/downloads/release/python-31210/
echo     2. Centang "Add python.exe to PATH" saat install.
echo     3. Jalankan ulang Setup_Voice_AI.bat.
goto :fail_exit

:step1_done
echo.

REM ============================================================================
REM [2/4] VIRTUAL ENVIRONMENT (app\.venv) & INSTALLER TOOLS
REM ============================================================================
echo [2/4] Menyiapkan Virtual Environment ^(app\.venv^)...
set "VENV_STATE=MISSING"
set "VENV_VER="
if not exist "%VENV_PY%" goto :venv_checked
"%VENV_PY%" -c "import sys; assert sys.version_info[:2] == (3, 12) and sys.maxsize > 2**32" >nul 2>&1
if errorlevel 1 (
    set "VENV_STATE=WRONG_VER"
    goto :venv_checked
)
set "VENV_STATE=OK"
set "VENV_VER_TMP=%TEMP%\jimat_venv_ver.txt"
if exist "%VENV_VER_TMP%" del /f /q "%VENV_VER_TMP%" >nul 2>&1
"%VENV_PY%" -c "import sys; print('.'.join(map(str, sys.version_info[:3])))" > "%VENV_VER_TMP%" 2>nul
if exist "%VENV_VER_TMP%" (
    set /p VENV_VER=<"%VENV_VER_TMP%"
    del /f /q "%VENV_VER_TMP%" >nul 2>&1
)
:venv_checked

if "%DRY_RUN%"=="1" (
    if "%VENV_STATE%"=="OK" echo   [OK] Virtual environment app\.venv sudah siap ^(Python %VENV_VER%^).
    if "%VENV_STATE%"=="WRONG_VER" echo   [PLAN] app\.venv memakai versi Python lain; akan dibuat ulang dengan Python 3.12.
    if "%VENV_STATE%"=="MISSING" echo   [PLAN] Membuat app\.venv dengan Python 3.12 ^(64-bit^).
    echo   [PLAN] Upgrade pip, wheel, dan setuptools ^>=77.0.3,^<82.
    goto :step2_done
)

if "%VENV_STATE%"=="WRONG_VER" (
    echo   [INFO] app\.venv bukan Python 3.12; membuat ulang agar kompatibel...
    rmdir /s /q "%VENV_DIR%"
    set "VENV_STATE=MISSING"
)

if "%VENV_STATE%"=="MISSING" (
    echo   [..] Membuat virtual environment app\.venv...
    "%PY312_EXE%" -m venv "%VENV_DIR%"
    if errorlevel 1 (
        echo   [ERROR] Gagal membuat virtual environment di "%VENV_DIR%".
        goto :fail_exit
    )
) else (
    echo   [OK] Virtual environment app\.venv aktif ^(Python %VENV_VER%^).
)

echo   [..] Memperbarui pip, wheel, dan setuptools kompatibel...
"%VENV_PY%" -m pip install --upgrade pip wheel
if errorlevel 1 (
    echo   [ERROR] Gagal memperbarui pip/wheel.
    goto :fail_exit
)
"%VENV_PY%" -m pip install --upgrade "setuptools>=77.0.3,<82"
if errorlevel 1 (
    echo   [ERROR] Gagal memasang setuptools ^>=77.0.3,^<82.
    goto :fail_exit
)

:step2_done
echo.

REM ============================================================================
REM [3/4] DETEKSI GPU & PYTORCH STACK (CUDA / CPU)
REM ============================================================================
echo [3/4] Mendeteksi GPU ^& Menyiapkan PyTorch ^(Latest^)...
call :detect_gpu
echo   [INFO] GPU Terdeteksi : %GPU_NAME%
if /i "%GPU_VENDOR%"=="NVIDIA" (
    echo   [INFO] CUDA Driver    : %CUDA_DRV_STR%
    if "%CUDA_DRIVER_OLD%"=="1" (
        echo   [PERINGATAN] Driver NVIDIA terdeteksi lama. Disarankan update driver NVIDIA
        echo                jika ingin performa penuh CUDA terbaru.
    )
) else (
    echo   [INFO] GPU non-NVIDIA : AI Voice Over memakai CPU; potong video JIMAT 310
    echo                         tetap memakai GPU AMF/QSV/CPU otomatis.
)
echo   [INFO] Target PyTorch : %TORCH_MODE% ^(%TORCH_INDEX%^)

if "%DRY_RUN%"=="1" (
    echo   [PLAN] Install torch dari %TORCH_INDEX%
    echo          ^(fallback otomatis untuk NVIDIA: cu132 -^> cu130 -^> cu128 -^> cpu^)
    echo   [PLAN] Install torchaudio ^& torchcodec ^(mengunci versi torch terpasang^).
    goto :step3_done
)

call :install_torch_with_fallback
if errorlevel 1 (
    echo   [ERROR] Gagal memasang PyTorch. Periksa koneksi internet Anda.
    goto :fail_exit
)

set "JIMAT_TORCH_PIN=%TEMP%\jimat_torch_pin.txt"
"%VENV_PY%" -c "import os, pathlib, torch; pathlib.Path(os.environ['JIMAT_TORCH_PIN']).write_text('torch==' + torch.__version__ + '\n', encoding='utf-8')"
if errorlevel 1 (
    echo   [ERROR] Gagal memverifikasi PyTorch setelah instalasi.
    goto :fail_exit
)

echo   [..] Memasang torchaudio ^& torchcodec ^(Latest kompatibel^)...
"%VENV_PY%" -m pip install --upgrade --upgrade-strategy only-if-needed -c "%JIMAT_TORCH_PIN%" --index-url "%ACTIVE_TORCH_INDEX%" --extra-index-url https://pypi.org/simple torchaudio torchcodec
if errorlevel 1 (
    echo   [INFO] Mencoba ulang torchaudio ^& torchcodec dari PyPI resmi...
    "%VENV_PY%" -m pip install --upgrade --upgrade-strategy only-if-needed -c "%JIMAT_TORCH_PIN%" torchaudio torchcodec
    if errorlevel 1 (
        echo   [ERROR] Gagal memasang torchaudio/torchcodec.
        goto :fail_exit
    )
)

:step3_done
echo.

REM ============================================================================
REM [4/4] LIBRARY VOICE AI & VERIFIKASI SIDECAR
REM ============================================================================
echo [4/4] Memasang Library Voice AI ^& Verifikasi Sidecar...
if "%DRY_RUN%"=="1" (
    echo   [PLAN] Daftar paket dari "%REQ_FILE%":
    for /f "usebackq eol=# delims=" %%L in ("%REQ_FILE%") do (
        echo          - %%L
    )
    if exist "%ROOT_DIR%\ffmpeg\bin\ffmpeg.exe" (
        echo   [OK] FFmpeg portable terdeteksi: "%ROOT_DIR%\ffmpeg\bin\ffmpeg.exe"
    ) else if exist "%ROOT_DIR%\tools\ffmpeg\bin\ffmpeg.exe" (
        echo   [OK] FFmpeg tools terdeteksi: "%ROOT_DIR%\tools\ffmpeg\bin\ffmpeg.exe"
    ) else (
        echo   [INFO] FFmpeg lokal belum di folder ini ^(pastikan ada di PATH atau folder ffmpeg\bin\^).
    )
    echo.
    echo ============================================================================
    echo  [DRY-RUN SELESAI] Tidak ada perubahan dilakukan pada sistem.
    echo  Untuk menjalankan instalasi sebenarnya, klik 2x: Setup_Voice_AI.bat
    echo ============================================================================
    exit /b 0
)

"%VENV_PY%" -m pip install --upgrade --upgrade-strategy only-if-needed -c "%JIMAT_TORCH_PIN%" -r "%REQ_FILE%"
if errorlevel 1 (
    echo   [ERROR] Gagal memasang dependency dari "%REQ_FILE%".
    goto :fail_exit
)

"%VENV_PY%" -m pip install --upgrade "setuptools>=77.0.3,<82" --disable-pip-version-check >nul 2>&1
if defined JIMAT_TORCH_PIN if exist "%JIMAT_TORCH_PIN%" del /f /q "%JIMAT_TORCH_PIN%" >nul 2>&1

set "JIMAT_APP_DIR=%APP_DIR%"
"%VENV_PY%" -c "import os, sys; sys.path.insert(0, os.environ['JIMAT_APP_DIR']); import torch, torchaudio, torchcodec, voxcpm, soundfile, numpy, librosa, edge_tts; from engine.voxcpm_engine import VoxCPMEngine; from engine.draft_tts_engine import DraftTTSEngine; print('  [OK] Python     :', '.'.join(map(str, sys.version_info[:3]))); print('  [OK] PyTorch    :', torch.__version__, '| CUDA:', torch.cuda.is_available()); print('  [OK] TorchAudio :', torchaudio.__version__); print('  [OK] VoxCPM     :', getattr(voxcpm, '__version__', 'installed')); print('  [OK] Edge-TTS   :', getattr(edge_tts, '__version__', 'installed')); print('  [OK] NumPy      :', numpy.__version__, '| SoundFile:', soundfile.__version__, '| Librosa:', librosa.__version__)"
if errorlevel 1 (
    echo.
    echo   [ERROR] Sebagian library Voice AI gagal di-import saat verifikasi akhir.
    goto :fail_exit
)

echo.
echo ============================================================================
echo                    SETUP VOICE AI SELESAI ^& SIAP DIPAKAI!
echo ============================================================================
echo  Jika JIMAT STUDIO sudah terbuka:
echo    - Masuk ke Tab 3 ^(JIMAT VOICE AI^) lalu klik tombol "Cek Ulang".
echo    - Atau jalankan jimat-studio.exe untuk membuka aplikasi.
echo ============================================================================
echo.

if "%NO_PAUSE%"=="1" exit /b 0

if exist "%ROOT_DIR%\jimat-studio.exe" (
    set "RUN_NOW="
    set /p "RUN_NOW=Ingin langsung membuka jimat-studio.exe sekarang? (Y/T): "
    if /i "!RUN_NOW!"=="Y" (
        start "" "%ROOT_DIR%\jimat-studio.exe"
        exit /b 0
    )
    if /i "!RUN_NOW!"=="YA" (
        start "" "%ROOT_DIR%\jimat-studio.exe"
        exit /b 0
    )
)
pause
exit /b 0

REM ============================================================================
REM SUBROUTINES
REM ============================================================================

:detect_python312
set "PY312_EXE="
set "PY312_VER="
set "PY_EXE_TMP=%TEMP%\jimat_pyexe.txt"
set "PY_VER_TMP=%TEMP%\jimat_pyver.txt"

where py >nul 2>&1
if not errorlevel 1 (
    if exist "%PY_EXE_TMP%" del /f /q "%PY_EXE_TMP%" >nul 2>&1
    py -3.12 -c "import sys; assert sys.maxsize > 2**32; print(sys.executable)" > "%PY_EXE_TMP%" 2>nul
    if exist "%PY_EXE_TMP%" (
        set "CAND_PY="
        set /p CAND_PY=<"%PY_EXE_TMP%"
        del /f /q "%PY_EXE_TMP%" >nul 2>&1
        if defined CAND_PY if exist "!CAND_PY!" set "PY312_EXE=!CAND_PY!"
    )
)
if defined PY312_EXE goto :verify_py312

for %%K in (
    "HKCU\Software\Python\PythonCore\3.12\InstallPath"
    "HKLM\Software\Python\PythonCore\3.12\InstallPath"
) do (
    if not defined PY312_EXE (
        for /f "tokens=2,*" %%A in ('reg query "%%~K" /v ExecutablePath 2^>nul') do (
            if exist "%%~fB" set "PY312_EXE=%%~fB"
        )
    )
)
if defined PY312_EXE goto :verify_py312

for %%P in (
    "%LocalAppData%\Programs\Python\Python312\python.exe"
    "%ProgramFiles%\Python312\python.exe"
    "C:\Python312\python.exe"
) do (
    if not defined PY312_EXE if exist "%%~P" set "PY312_EXE=%%~P"
)
if defined PY312_EXE goto :verify_py312

where python >nul 2>&1
if not errorlevel 1 (
    if exist "%PY_EXE_TMP%" del /f /q "%PY_EXE_TMP%" >nul 2>&1
    python -c "import sys; assert sys.version_info[:2]==(3,12) and sys.maxsize>2**32; print(sys.executable)" > "%PY_EXE_TMP%" 2>nul
    if exist "%PY_EXE_TMP%" (
        set "CAND_PY="
        set /p CAND_PY=<"%PY_EXE_TMP%"
        del /f /q "%PY_EXE_TMP%" >nul 2>&1
        if defined CAND_PY if exist "!CAND_PY!" set "PY312_EXE=!CAND_PY!"
    )
)

:verify_py312
if not defined PY312_EXE exit /b 1
if exist "%PY_VER_TMP%" del /f /q "%PY_VER_TMP%" >nul 2>&1
"%PY312_EXE%" -c "import sys; assert sys.version_info[:2]==(3,12) and sys.maxsize>2**32; print('.'.join(map(str, sys.version_info[:3])))" > "%PY_VER_TMP%" 2>nul
if exist "%PY_VER_TMP%" (
    set /p PY312_VER=<"%PY_VER_TMP%"
    del /f /q "%PY_VER_TMP%" >nul 2>&1
)
if not defined PY312_VER (
    set "PY312_EXE="
    exit /b 1
)
exit /b 0

:detect_gpu
set "GPU_VENDOR=OTHER"
set "GPU_NAME=Tidak terdeteksi"
set "CUDA_DRV_STR=Tidak ada"
set "CUDA_DRIVER_OLD=0"
set "TORCH_MODE=cpu"
set "TORCH_INDEX=https://download.pytorch.org/whl/cpu"

set "NVSMI="
for /f "delims=" %%N in ('where nvidia-smi 2^>nul') do if not defined NVSMI set "NVSMI=%%~fN"
if not defined NVSMI if exist "%SystemRoot%\System32\nvidia-smi.exe" set "NVSMI=%SystemRoot%\System32\nvidia-smi.exe"
if not defined NVSMI if exist "%ProgramFiles%\NVIDIA Corporation\NVSMI\nvidia-smi.exe" set "NVSMI=%ProgramFiles%\NVIDIA Corporation\NVSMI\nvidia-smi.exe"

set "GPU_TMP=%TEMP%\jimat_gpu_info.txt"
if exist "%GPU_TMP%" del /f /q "%GPU_TMP%" >nul 2>&1
powershell -NoProfile -ExecutionPolicy Bypass -Command "$nv=$env:NVSMI; $vendor='OTHER'; $gname=''; $cuda='N/A'; $mode='cpu'; if($nv -and (Test-Path $nv)){ try { $raw=(& $nv 2>$null) -join [char]10; $q=(& $nv --query-gpu=name --format=csv,noheader 2>$null | Select-Object -First 1); if($q -and ($raw -match 'CUDA Version:\s*(\d+)\.(\d+)')){ $vendor='NVIDIA'; $gname=$q.Trim(); $maj=[int]$matches[1]; $min=[int]$matches[2]; $cuda=([string]$maj+'.'+[string]$min); if($maj -gt 13 -or ($maj -eq 13 -and $min -ge 2)){ $mode='cu132' } elseif($maj -eq 13){ $mode='cu130' } elseif($maj -eq 12 -and $min -ge 8){ $mode='cu128' } else { $mode='cu128_old' } } } catch {} }; if(-not $gname){ try { $gname=((Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name) -join ', ') } catch {} }; if(-not $gname){ $gname='Tidak terdeteksi' }; [System.IO.File]::WriteAllText($env:GPU_TMP, ($vendor+'|'+$gname+'|'+$cuda+'|'+$mode), [System.Text.UTF8Encoding]::new($false))" >nul 2>&1

if exist "%GPU_TMP%" (
    for /f "usebackq tokens=1,2,3,4 delims=|" %%A in ("%GPU_TMP%") do (
        set "GPU_VENDOR=%%A"
        set "GPU_NAME=%%B"
        set "CUDA_DRV_STR=%%C"
        set "TORCH_MODE=%%D"
    )
    del /f /q "%GPU_TMP%" >nul 2>&1
)

if /i "%TORCH_MODE%"=="cu132" (
    set "TORCH_INDEX=https://download.pytorch.org/whl/cu132"
) else if /i "%TORCH_MODE%"=="cu130" (
    set "TORCH_INDEX=https://download.pytorch.org/whl/cu130"
) else if /i "%TORCH_MODE%"=="cu128" (
    set "TORCH_INDEX=https://download.pytorch.org/whl/cu128"
) else if /i "%TORCH_MODE%"=="cu128_old" (
    set "TORCH_MODE=cu128"
    set "CUDA_DRIVER_OLD=1"
    set "TORCH_INDEX=https://download.pytorch.org/whl/cu128"
) else (
    set "TORCH_MODE=cpu"
    set "TORCH_INDEX=https://download.pytorch.org/whl/cpu"
)
exit /b 0

:install_torch_with_fallback
if /i "%TORCH_MODE%"=="cu132" (
    call :try_torch_idx "cu132" "https://download.pytorch.org/whl/cu132" && exit /b 0
    echo   [INFO] Fallback ke CUDA 13.0 ^(cu130^)...
    call :try_torch_idx "cu130" "https://download.pytorch.org/whl/cu130" && exit /b 0
    echo   [INFO] Fallback ke CUDA 12.8 ^(cu128^)...
    call :try_torch_idx "cu128" "https://download.pytorch.org/whl/cu128" && exit /b 0
    echo   [INFO] Fallback ke mode CPU...
    call :try_torch_idx "cpu" "https://download.pytorch.org/whl/cpu" && exit /b 0
    exit /b 1
)
if /i "%TORCH_MODE%"=="cu130" (
    call :try_torch_idx "cu130" "https://download.pytorch.org/whl/cu130" && exit /b 0
    echo   [INFO] Fallback ke CUDA 12.8 ^(cu128^)...
    call :try_torch_idx "cu128" "https://download.pytorch.org/whl/cu128" && exit /b 0
    echo   [INFO] Fallback ke mode CPU...
    call :try_torch_idx "cpu" "https://download.pytorch.org/whl/cpu" && exit /b 0
    exit /b 1
)
if /i "%TORCH_MODE%"=="cu128" (
    call :try_torch_idx "cu128" "https://download.pytorch.org/whl/cu128" && exit /b 0
    echo   [INFO] Fallback ke mode CPU...
    call :try_torch_idx "cpu" "https://download.pytorch.org/whl/cpu" && exit /b 0
    exit /b 1
)
call :try_torch_idx "cpu" "https://download.pytorch.org/whl/cpu"
exit /b %ERRORLEVEL%

:try_torch_idx
set "TRY_MODE=%~1"
set "TRY_URL=%~2"
echo   [..] Memasang torch ^(%TRY_MODE%^)...
"%VENV_PY%" -m pip install --upgrade --index-url "%TRY_URL%" torch
if errorlevel 1 exit /b 1
set "ACTIVE_TORCH_MODE=%TRY_MODE%"
set "ACTIVE_TORCH_INDEX=%TRY_URL%"
exit /b 0

:fail_exit
if defined JIMAT_TORCH_PIN if exist "%JIMAT_TORCH_PIN%" del /f /q "%JIMAT_TORCH_PIN%" >nul 2>&1
echo.
echo ============================================================================
echo  SETUP TERHENTI KARENA ERROR. Periksa pesan di atas untuk detailnya.
echo ============================================================================
if "%NO_PAUSE%"=="0" if "%DRY_RUN%"=="0" pause
exit /b 1
