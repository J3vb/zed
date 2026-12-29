# Zed Personal installeren op Windows (x64 en ARM64)

Met de handmatige GitHub-workflow **Build personal Windows release** (`.github/workflows/windows_release.yml`) bouw je deze fork als release-versie voor zowel **Windows x64** als **Windows ARM64** op gratis standaard-runners van GitHub (`windows-2022` en `windows-11-arm`).

## 1. De release bouwen op GitHub

1. Open de repository `J3vb/zed` op GitHub en ga naar het tabblad **Actions**.
2. Kies links de workflow **Build personal Windows release**.
3. Klik rechtsboven op **Run workflow**, kies de branch (meestal `dev`) en klik op **Run workflow**.
4. Wacht tot beide jobs klaar zijn (`build (x64)` en `build (arm64)`).
5. Onderaan de voltooide workflow-run staan twee downloads onder **Artifacts** (30 dagen beschikbaar):
   - **`Zed-Personal-windows-x64`** — voor een Windows x64-pc
   - **`Zed-Personal-windows-arm64`** — voor een Windows ARM64-pc

## 2. Installeren op je Windows x64-pc

1. Download het artifact **`Zed-Personal-windows-x64`** en pak het zip-bestand uit.
2. In de uitgepakte map vind je:
   - `Zed-Personal-Setup-x64.exe` (de installer — aanbevolen)
   - `Zed-Personal-portable-x64.zip` (alternatief zonder installer)
   - `SHA256SUMS.txt` (SHA-256 controlegetallen)
3. Dubbelklik op **`Zed-Personal-Setup-x64.exe`**.
   - Omdat deze persoonlijke build niet met een commercieel certificaat is ondertekend, toont Windows Defender SmartScreen eenmalig een melding. Klik op **Meer informatie** en daarna op **Toch uitvoeren**.
4. Volg de installer:
   - Installatiemap: `%LOCALAPPDATA%\Programs\Zed Personal` (geen beheerdersrechten nodig).
   - Startmenu-snelkoppeling: **Zed Personal**.
   - Optioneel kun je een bureaubladsnelkoppeling en de losse CLI `zed-personal` aan `PATH` toevoegen (die overschrijft de gewone `zed`-CLI niet).

## 3. Installeren op je Windows ARM64-pc

1. Download het artifact **`Zed-Personal-windows-arm64`** (kies op een ARM64-pc altijd de `arm64`-versie, niet de `x64`-versie) en pak het zip-bestand uit.
2. Dubbelklik op **`Zed-Personal-Setup-arm64.exe`**.
   - Klik bij de eenmalige SmartScreen-melding op **Meer informatie** → **Toch uitvoeren**.
3. Volg dezelfde stappen als bij x64. De installer controleert automatisch dat hij op ARM64 draait en installeert de native ARM64-binaries (`ZedPersonal.exe`, `bin\zed-personal.exe`, `conpty.dll`, `onnxruntime.dll`, `sherpa-onnx-c-api.dll` en `arm64\OpenConsole.exe`).

### `llama.cpp` installeren op x64 en ARM64

Open in **Zed Personal** links **Local Agents** en klik op **Install llama.cpp**. Zed kiest automatisch de officiële release van `ggml-org/llama.cpp` die bij die pc past en controleert vóór het uitpakken het SHA-256 controlegetal van GitHub:

- **Windows ARM64** (alleen bij de native `arm64`-build):
  - NVIDIA-GPU met driver >= 580 en compute capability >= 7.5: `llama-*-bin-win-cuda-13.*-arm64.zip` + `cudart-llama-bin-win-cuda-13.*-arm64.zip`
  - Vulkan-GPU (of oudere NVIDIA CUDA 12-driver): `llama-*-bin-win-vulkan-arm64.zip`
  - Geen geschikte GPU / Vulkan: `llama-*-bin-win-cpu-arm64.zip`
- **Windows x64**:
  - NVIDIA-GPU met driver >= 580 en compute capability >= 7.5: `llama-*-bin-win-cuda-13.*-x64.zip` + `cudart-llama-bin-win-cuda-13.*-x64.zip`
  - NVIDIA-GPU met driver >= 528 en compute capability >= 5.0: `llama-*-bin-win-cuda-12.*-x64.zip` + `cudart-llama-bin-win-cuda-12.*-x64.zip`
  - Vulkan-GPU: `llama-*-bin-win-vulkan-x64.zip`
  - CPU-only: `llama-*-bin-win-cpu-x64.zip`

## 4. Hoe Zed Personal gescheiden blijft van de gewone Zed

- **Eigen naam en proces**: de app heet **Zed Personal** (`ZedPersonal.exe`), heeft een eigen taakbalkgroep (`J3vb.Zed.Personal`), eigen Startmenu-item en een eigen single-instance mutex (`Zed-Personal-Instance-Mutex`), zodat hij probleemloos tegelijk naast de gewone Zed kan draaien.
- **Eigen instellingen- en gegevensmap**:
  - Instellingen: `%APPDATA%\Zed Personal` (de gewone Zed gebruikt `%APPDATA%\Zed`)
  - Gegevens, cache, extensies, logs en `llama.cpp`: `%LOCALAPPDATA%\Zed Personal` (de gewone Zed gebruikt `%LOCALAPPDATA%\Zed`)
  - Het `zed://`-protocol en de gewone `zed`-CLI blijven onaangeraakt voor de gewone Zed.
- **Geen vervanging door officiële Zed-updates of telemetrie**: automatische update-checks en telemetrie naar `zed.dev` zijn uitgeschakeld en `auto_update_helper.exe` wordt niet meegeleverd. Handmatig controleren op updates toont alleen een melding dat dit een persoonlijke build is.
- **API-sleutels altijd in Windows Credential Manager (ook voor lokale `llama-server`)**: elke release-build gebruikt onvoorwaardelijk de systeemkluis van Windows (`KeychainCredentialsProvider`) en schrijft nooit sleutels in platte tekst naar `development_credentials` of `settings.json`. Wanneer Zed zelf een lokale `llama-server` start, wordt deze zonder browser-WebUI (`--no-webui`) gestart en automatisch voorzien van een willekeurige 256-bit API-sleutel in Windows Credential Manager zodat websites in je browser niet mee kunnen praten op `127.0.0.1`.

## 5. Updaten en verwijderen

- **Updaten**: start de workflow **Build personal Windows release** opnieuw op GitHub, download de nieuwe `Zed-Personal-Setup-<arch>.exe` en voer die uit. Je instellingen in `%APPDATA%\Zed Personal` en je gewone Zed blijven behouden.
- **Verwijderen**: ga naar Windows **Instellingen → Apps → Geïnstalleerde apps**, zoek **Zed Personal** en kies **Verwijderen**. Wil je daarna ook alle eigen instellingen en gedownloade bestanden opruimen, verwijder dan handmatig `%APPDATA%\Zed Personal` en `%LOCALAPPDATA%\Zed Personal`.

## Zelf lokaal bouwen (optioneel)

Wil je de release-versie lokaal op een Windows-pc bouwen (bijvoorbeeld om te testen zonder op GitHub Actions te wachten):

```powershell
powershell -ExecutionPolicy Bypass -File .\script\personal-windows-release.ps1 -Architecture x64
```

De bestanden verschijnen in `target\personal-windows\x64\` (als Inno Setup 6 geïnstalleerd is inclusief `Zed-Personal-Setup-x64.exe`, en altijd met `Zed-Personal-portable-x64.zip` en `SHA256SUMS.txt`).
