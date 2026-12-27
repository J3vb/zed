# Windows-testbuild (`windows-test-build`)

Testverslag van de samengevoegde Windows-build op branch `windows-test-build` (vanaf `main`/`dev`), met daarin:

1. `claude/project-thread-oq1vzz` (denkniveau van Qwen / `llama.cpp`)
2. `claude/project-thread-xcmja1` (vast linkermenu met volledige pagina's via `Workspace::show_page`)
3. `claude/project-thread-b0lz75` t/m commit `692b053` (pagina `Local Agents` met tab `Models` en tab `Server`)
4. `claude/project-thread-lswelz` (PR 5: pagina `Second Brain`, agent-feiten via ingebouwde MCP-server, goedkeuring en Undo)
5. `second-brain-sync` (geserialiseerde Git-sync voor `notes/` en `_meta/` met offline catch-up, conflictbehoud en secret-gate)
6. `llama-install` (knop **Install llama.cpp** op `Local Agents` met automatische GPU/CPU-keuze en SHA-256-verificatie)
7. `claude/project-thread-zc2scb` (PR 4: GitHub Actions-workflow `.github/workflows/dev_tests.yml` met `cargo fmt --all -- --check` en Windows-testrun met `-D warnings`)

Aanvullend gekoppeld en hersteld op deze branch:
- `LocalAgentsPage` opent als volledige pagina via `Workspace::show_page` vanuit het linkermenu, het `+`-menu van het Agent-paneel en `zed::LocalAgents`.
- `SecondBrainPage` toont de live Git-syncstatus en de knop **Sync now** (gekoppeld aan `GitSyncCoordinator`) en biedt een **Move**-menu om notities tussen projecten en `Shared` te verplaatsen.
- De toast `"<Agent> wants to change your Second Brain"` verdwijnt nu direct wanneer een voorstel op de Second Brain-pagina zelf wordt afgewezen, goedgekeurd of ongedaan gemaakt.

## Wat werkt

### Linkermenu en volledige pagina's
- **Vast linkermenu**: opent automatisch naast de werkruimte en verbergt zolang het open staat het applicatiemenu (`≡`) in de titelbalk.
- **`+ New thread`**: opent als volledige pagina, toont beschikbare agents én (zodra een lokaal model geladen is) de sectie **Local Agents**; kiezen van een lokaal model opent een chat met dat model voorgeselecteerd.
- **`Projects`**: opent als volledige pagina met zoekveld, projectkaart(en), **Open Folder...**, **Open Remote...** en **New Window**.
- **`Second Brain`**: opent als volledige pagina via `Workspace::show_page` vanuit het linkermenu (met actieve markering) en via `second_brain::OpenSecondBrain`.
- **`Local Agents`**: opent als volledige pagina via `Workspace::show_page` vanuit het linkermenu (met actieve markering) en vanuit **Add More Local Agents** in het `+`-menu van het Agent-paneel.
- **`Settings`**: opent ingebed als volledige pagina binnen hetzelfde venster en ruimt de opgeslagen `SettingsWindow`-referentie netjes op wanneer het venster sluit; **Edit in settings.json** opent `settings.json` uit de aparte `--user-data-dir`-map.
- **`More`**: opent als volledige pagina met alle menu-opdrachten in kolommen en Windows-sneltoetsen.
- **Bovenbalk linkermenu**:
  - Zijbalk in-/uitklappen werkt; bij inklappen over een volledige pagina verschijnt een heropen-knop in de titelbalk.
  - **Thread History** (klok-icoon) opent het archief en houdt de bovenbalk zichtbaar zodat je met dezelfde knop terug kunt keren.
  - **Recent Projects** opent de popover en sluit met `Esc`.
- **Editor en chat afwisselen**: een bestand openen (`Ctrl+N` / `Ctrl+P`) sluit de volledige pagina/chat en toont boven de editor de balk **Back to thread**, waarmee je direct terugschakelt naar de volledige chat.

### `Local Agents`: installeren van `llama.cpp`, echt model downloaden, chatten en stoppen
- **Hardware-detectie**: herkent op Windows zowel systeemgeheugen als een NVIDIA-GPU (via `nvidia-smi`, zonder opflitsend consolevenster) en toont de geheugenbalk met `Fits` / `Might fit, tight` / `Too big`.
- **Installatie via knop `Install llama.cpp`**:
  - Zonder bestaande `llama-server` toont `Local Agents` de waarschuwing met **Install llama.cpp**.
  - Klikken op **Install llama.cpp** koos automatisch de officiële Windows CUDA 13-release plus de `cudart`-bibliotheken (`1 of 2` / `2 of 2`) met live voortgangsbalk en knop **Cancel**, verifieerde SHA-256, pakte veilig en atomisch uit in `<user-data-dir>\llama.cpp\program\llama-server.exe` zonder achterblijvende staging-mappen, en startte `llama-server.exe` direct in routermodus.
- **Klein model (< 2 GB) downloaden, starten, chatten en stoppen**:
  - Gezocht naar `unsloth/Qwen3-1.7B-GGUF` en de standaard kwantisatie `Q4_K_M` (**1,1 GB**, `Fits`) geïnstalleerd met live downloadvoortgangsbalk.
  - Met **Start** werd het model in het geheugen geladen (`In memory`, 40K context); het verscheen direct onder **Local Agents** op `+ New thread`.
  - In de chat gaf het lokale model via de echte lokale `llama-server.exe` direct antwoord (inclusief bijgewerkte context-/tokenmeter).
  - Klikken op **Stop** bij het model beëindigde het worker-proces direct (terug naar `No model in memory`); klikken op **Stop** op tab **Server** stopte ook de router-server schoon zonder achterblijvende `llama-server.exe`-processen.
- **Tab `Models` en tab `Server`**:
  - Filters (**All**, **Installed**, **Not Installed**, **Fits**), **Versions**, per-model **Settings** (**Context size** en **Thinking**), en **Server**-instellingen (**This PC** / **Another PC**, **Start with Zed**, **Allow other PCs**, **API key** -> **Generate**, **Port**, **Sleep when not used**) werken zoals verwacht.

### `Second Brain` met echt lokaal model en Git-sync
- **Map kiezen**: de Windows-mapkiezer (`Choose...`) en **Use this folder** werken; een map binnen een code-repository wordt geweigerd, terwijl een eigen Git-repo voor de Second Brain wel wordt geaccepteerd en automatisch Git-sync start.
- **Notities maken, bewerken, zoeken en verplaatsen**: nieuwe notities opslaan, bewerken, terugvinden via SQLite FTS5 met gemarkeerde treffers, en verplaatsen via het **Move**-dropdownmenu tussen een project en `Shared by all projects`.
- **Schijfconflict bij bewerken (PR 5 stap 6)**: als een notitie op schijf wijzigt terwijl je typt, overschrijft **Save** niets en toont **Keep both**, **Keep mine** en **Keep the other**; **Keep both** bewaart beide versies zonder tekstverlies.
- **Echt lokaal model gebruikt `second-brain` MCP-tools (verzonnen notities)**:
  - Zed's ingebouwde loopback HTTP MCP-server (`second-brain`) werd automatisch aangeboden aan het lokale model `Qwen3-1.7B-GGUF:Q4_K_M`.
  - **Feit bewaren (`add_fact`)**: op verzoek om een verzonnen staging-poort (`9443`) te onthouden riep het lokale model `add_fact` aan; het feit werd direct weggeschreven naar `notes/projects/<project>/memory/facts.md` en verscheen onder **Added by agents** met **Open note** en **Undo**.
  - **Zoeken (`search_notes`)**: op verzoek om het verzonnen release-codewoord (`blue-pelican-42`) op te zoeken riep het lokale model `search_notes` aan en vond de verzonnen notitie `Release Policy` (inclusief de inhoud met het codewoord).
  - **Wijzigingsvoorstel (`propose_change`) en verdwijnen van de toast**: het lokale model diende een wijzigingsvoorstel in op `release-policy.md`. De toast `Zed wants to change your Second Brain` verscheen, het voorstel stond onder **Added by agents (1)** -> **Waiting for you**, en klikken op **Decline** op de pagina zelf liet zowel het voorstel naar **Earlier (`Declined`)** verhuizen als de toast **direct verdwijnen**.
- **Git-syncstatus en knop `Sync now`** (getest met uitsluitend lokale bare/clone test-repo's, zonder GitHub-repo):
  - De kopbalk toont een gekleurde statusstip (`Synced · Just now`, `Syncing…`, `Offline`, `conflict(s)` of `blocked (secret)`) naast **Sync now** (of `On this PC only` zonder `.git`).
  - **Sync now** committe en pushte wijzigingen naar de lokale bare remote en haalde een push vanaf een tweede lokale clone live binnen.

### Tests van alle aangepaste crates
Alle unit- en integratietests van alle **14** aangepaste/nieuwe crates (en `cargo fmt --all -- --check`) slagen op Windows zonder compilerwaarschuwingen:

| Crate | Resultaat |
| --- | --- |
| `agent_ui` | 643 geslaagd, 0 mislukt |
| `language_models` | 162 geslaagd, 0 mislukt |
| `left_menu` | 3 geslaagd, 0 mislukt |
| `llama_cpp` | 10 geslaagd, 0 mislukt |
| `project` | 579 geslaagd (121 unit, 458 integratie), 6 genegeerd, 0 mislukt |
| `second_brain` | 49 geslaagd (19 unit, 12 `agent_writes`, 7 `git_sync`, 11 `integration`), 0 mislukt |
| `second_brain_ui` | 10 geslaagd (incl. toast-dismissal, verplaatsen en lokale Git-sync), 0 mislukt |
| `settings_content` | 55 geslaagd (52 unit, 1 integratie, 2 doctests), 1 genegeerd, 0 mislukt |
| `settings_ui` | 73 geslaagd, 0 mislukt |
| `sidebar` | 179 geslaagd, 0 mislukt |
| `title_bar` | 8 geslaagd, 0 mislukt |
| `workspace` | 320 geslaagd, 0 mislukt |
| `zed` | 155 geslaagd, 1 genegeerd, 0 mislukt |
| `zed_actions` | Gecompileerd (geen eigen tests) |
| **Totaal** | **2.246 geslaagd, 0 mislukt, 8 genegeerd** |

## Wat niet getest is en aandachtspunten

- **Review-melding bovenaan `README.md`**: staat bewust nog bovenaan `README.md` zodat je die zelf handmatig kunt weghalen bij je review vóór het mergen.
- **Niet getest op macOS of Linux**: alleen op Windows x64 met NVIDIA CUDA gebouwd en live getest (Vulkan-, CPU-only- en macOS/Linux-builds voor `llama-install` zijn alleen via unit tests gecontroleerd).
- **Niet getest tegen GitHub of een externe server**: Git-sync is alleen met lokale test-repo's getest (geen GitHub-repo of echte remote credentials); verbinding met een externe `llama.cpp`-server op een andere computer (`Another PC`) is alleen via unit tests en UI-state gecontroleerd.
- **Kleine modellen (< 2 GB) en tool-calling**: een klein 1.7B-model kan bij eerste pogingen een suboptimale tool-scope (`shared` in plaats van `all`) kiezen of FTS5-markeringen (`[...]`) overnemen in `old_text`; dit is modelgedrag van kleine modellen en geen fout in de MCP-server.
- **Andere engines**: in de dropdown **Engine: llama.cpp** zijn `Ollama (later)` en `LM Studio (later)` bewust uitgeschakeld.
- **Bouwen met Visual Studio Build Tools**: initialiseer eerst de MSVC x64-omgeving via `vcvars64.bat` en stel zo nodig `ZED_RC_TOOLKIT_PATH` in.
- **Melding over `zed-cli` in dev-build**: als alleen de `zed`-binary gebouwd is, logt de debug-build bij het starten eenmalig `Error: could not find zed-cli ...` op stderr (onschadelijk).
- **Sleutelopslag in dev-builds**: een dev-build schrijft API-sleutels standaard in platte tekst naar `development_credentials` in de config-map. Stel `ZED_DEVELOPMENT_USE_KEYCHAIN=1` in zodra je echte sleutels gebruikt.

## Opgeloste fouten (aparte commit per fout)

1. **`zed`: ontbrekende `"left_menu"`-namespace in `test_action_namespaces`** — toegevoegd aan `crates/zed/src/zed.rs`.
2. **`agent_ui`: overlappende modelkaarten bij uitklappen van `Versions` of `Settings`** — `.flex_none()` op `card_frame`, banners en geheugenbalk in `LocalAgentsPage`.
3. **`sidebar`: vastlopen in Thread History (`Archive`)** — `render_sidebar_header` blijft zichtbaar in `SidebarView::Archive` bij actief linkermenu.
4. **`title_bar`: geen knop om linkermenu te heropenen over een volledige pagina** — heropen-knop toegevoegd in de titelbalk.
5. **`zed`: ontbrekende `"second_brain"`-namespace in `test_action_namespaces`** — toegevoegd aan `crates/zed/src/zed.rs`.
6. **`second_brain_ui`: toast bleef staan na afwijzen op de pagina zelf** — `StoreEvent::AgentWriteResolved` laat `workspace.dismiss_toast` direct de bijbehorende toast sluiten (getest in unit test én live).
7. **`second_brain`: binaire/niet-UTF-8 bestanden sloegen pre-commit secret-scan over** — `sync.rs` blokkeert niet-UTF-8 bestanden voortaan in plaats van ze blind te committen.
8. **`second_brain`: Windows sharing violations en verbatim `\\?\`-paden in watcher** — retry bij Windows-foutcodes 32/33 in `storage.rs` en `dunce::simplified` vóór canonicalisatie in `index.rs`.
9. **`second_brain`: verborgen hersteltekst in `AgentWrites::list`** — privé `restore_content`/`restore_existed`-velden gestript vóór serialisatie.
10. **`settings_ui`: geheugenlek bij gesloten vensters met ingebedde `SettingsWindow`** — `cx.observe_release` verwijdert het venster uit `EmbeddedSettings` bij sluiten.
11. **`second_brain`: single-token URL-credentials in git-foutmeldingen en secret-scanner** — uitgebreide redactie voor `https://<token>@host` zonder dubbele punt.
12. **`second_brain`: Windows schijfletterpaden ten onrechte als SCP-style Git-remote behandeld** — `project.rs` weigert lokale `C:\...`-paden bij remote-normalisatie.
13. **`second_brain_ui`: mogelijk tekstverlies tijdens opslaan of wisselen van map en ongeldige Windows-notitietitels** — editor tijdelijk read-only tijdens opslaan, draft leegmaken bij opslaan en `FolderChanged`, en Windows-veilige bestandsnaam-slugs.
14. **`agent_ui`: veilig omwisselen van `llama.cpp`-installatiemap** — backup-swap en opruimen van achtergebleven `program-new-*`/`program-old-*`-stagingmappen.
15. **`second_brain`: lokale niet-syncbestanden tijdens merge-conflicten** — `git rm --cached` gebruikt zodat niet-gesyncte lokale bestanden op schijf intact blijven.
16. **`second_brain_ui`: volgorde bij mapkeuze, background-drop, `ask_first`-race en verouderde sync-status** — opgelost in `store.rs`.
17. **`agent_ui`: URL-wissel, lokale guard en begrensd uitlezen van `llama-server.log`** — `llama-server.log` wordt bij start ingekort en foutlezing is begrensd tot de laatste 16 KiB.
18. **`agent_ui`: dubbele `ElementId`-botsingen tussen modelkaarten** — modelkaart-ID's gescoped per repository.
19. **`llama_cpp`: dubbele slashes bij API-URL's met afsluitende `/`** — afsluitende slashes getrimd in `crates/llama_cpp/src/llama_cpp.rs`.
20. **Compile-, opmaak- en testfixes** — `Editor::set_read_only`-aanroep en `EmbeddedSettings`-lookup hersteld, `cargo fmt --all` uitgevoerd voor CI, en `GlobalFs` geregistreerd in `opens_as_full_area_page_when_enabled`.

## Zelf bouwen en starten naast de gewone Zed

### 1. Bouwen (vanuit de repo-map)

Open een **Developer Command Prompt for VS 2022** (of initialiseer `vcvars64.bat` vanuit PowerShell):

```powershell
cmd /c 'call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" && set "ZED_RC_TOOLKIT_PATH=C:\Program Files (x86)\Windows Kits\10\bin\<SDK_VERSION>\x64" && cargo build --bin zed'
```

Vervang `<SDK_VERSION>` door een geïnstalleerde Windows SDK-versie (bijvoorbeeld `10.0.26100.0`).

### 2. Starten met aparte gegevens- en instellingenmap

Omdat de dev-build een eigen app-identifier (`dev.zed.Zed-Dev`) gebruikt en `--user-data-dir` zowel de data-map als de `config`-submap omleidt, draait hij veilig naast de gewone geïnstalleerde Zed zonder bestaande instellingen of sessies te wijzigen.

Gebruik `ZED_DEVELOPMENT_USE_KEYCHAIN=1` als je echte API-sleutels invoert:

```powershell
$env:ZED_DEVELOPMENT_USE_KEYCHAIN = "1"
.\target\debug\zed.exe --user-data-dir "$env:LOCALAPPDATA\Zed-Windows-Test"
```

Optioneel kun je een losse testprojectmap meegeven als laatste argument:

```powershell
.\target\debug\zed.exe --user-data-dir "$env:LOCALAPPDATA\Zed-Windows-Test" "$env:LOCALAPPDATA\Zed-Windows-Test-Project"
```

## Geheugengebruik naast de gewone Zed

Gemeten op Windows met beide instanties gelijktijdig actief (eigen debug-build met een klein testproject in `--user-data-dir`, gewone Zed open op een groot project):

| Proces | Moment | Working Set | Private Memory |
| --- | --- | ---: | ---: |
| Eigen debug-build (`target\debug\zed.exe`) | Direct na opstarten | ~225 MB | ~132 MB |
| Eigen debug-build (`target\debug\zed.exe`) | Met `llama.cpp` + geladen `Qwen3-1.7B` (`Q4_K_M`, 1,1 GB) | ~254 MB | ~145 MB |
| Eigen debug-build (`target\debug\zed.exe`) | Na chat + `Second Brain` MCP (`add_fact`, `search_notes`, `propose_change`) + stoppen server | ~305 MB | ~171 MB |
| `llama-server.exe` (router) | Draaiend, zonder model in geheugen | ~240–246 MB | ~317 MB |
| `llama-server.exe` (model-worker) | Met `Qwen3-1.7B:Q4_K_M` geladen (40K context) | ~1.613 MB | ~6.245 MB |
| Gewone Zed (`Zed.exe`, hoofdproces + helper) | Gelijktijdig actief | ~299–474 MB | ~1.033 MB |

De eigen debug-build zelf gebruikt naast de gewone Zed ruwweg **225–305 MB Working Set** (~132–171 MB Private Memory). Zodra het model en de `llama.cpp`-server gestopt worden, komt het geheugen van beide `llama-server.exe`-processen direct weer vrij.
