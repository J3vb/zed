# Windows-testbuild (`windows-test-build`)

Testverslag van de samengevoegde Windows-build op branch `windows-test-build` (vanaf `main`), met in deze volgorde:

1. `claude/project-thread-oq1vzz` (denkniveau van Qwen / `llama.cpp`)
2. `claude/project-thread-xcmja1` (vast linkermenu met volledige pagina's via `Workspace::show_page`)
3. `claude/project-thread-b0lz75` t/m commit `692b053` (pagina `Local Agents` met tab `Models` en tab `Server`)
4. `claude/project-thread-lswelz` (PR 5: pagina `Second Brain`, agent-feiten via ingebouwde MCP-server, goedkeuring en Undo)
5. `second-brain-sync` (geserialiseerde Git-sync voor `notes/` en `_meta/` met offline catch-up, conflictbehoud en secret-gate)

Aanvullend gekoppeld op deze testbranch:
- `LocalAgentsPage` opent nu als volledige pagina via `Workspace::show_page` vanuit het linkermenu, het `+`-menu van het Agent-paneel en `zed::LocalAgents`.
- `SecondBrainPage` toont nu de live Git-syncstatus en de knop **Sync now** (gekoppeld aan `GitSyncCoordinator`) en biedt een **Move**-menu om notities tussen projecten en `Shared` te verplaatsen.

## Wat werkt

### Linkermenu en volledige pagina's
- **Vast linkermenu**: opent automatisch naast de werkruimte en verbergt zolang het open staat het applicatiemenu (`≡`) in de titelbalk.
- **`+ New thread`**: opent als volledige pagina, toont beschikbare agents én (zodra een lokale server draait) de sectie **Local Agents**; **Open thread** / **Start** schakelt naar de chat over de volledige breedte.
- **`Projects`**: opent als volledige pagina met zoekveld, projectkaart(en), **Open Folder...**, **Open Remote...** en **New Window**.
- **`Second Brain`**: opent als volledige pagina via `Workspace::show_page` vanuit het linkermenu (met actieve markering) en via `second_brain::OpenSecondBrain`.
- **`Local Agents`**: opent als volledige pagina via `Workspace::show_page` vanuit het linkermenu (met actieve markering) en vanuit **Add More Local Agents** in het `+`-menu van het Agent-paneel.
- **`Settings`**: opent ingebed als volledige pagina binnen hetzelfde venster; **Edit in settings.json** sluit de pagina en opent `settings.json` uit de aparte `--user-data-dir`-map zonder de gewone Zed-instellingen aan te raken.
- **`More`**: opent als volledige pagina met alle menu-opdrachten in kolommen en Windows-sneltoetsen.
- **Bovenbalk linkermenu**:
  - Zijbalk in-/uitklappen werkt; bij inklappen over een volledige pagina verschijnt een heropen-knop in de titelbalk.
  - **Thread History** (klok-icoon) opent het archief en houdt de bovenbalk zichtbaar zodat je met dezelfde knop terug kunt keren.
  - **Recent Projects** opent de popover en sluit met `Esc`.
- **Editor en chat afwisselen**: een bestand openen (`Ctrl+N` / `Ctrl+P`) sluit de volledige pagina/chat en toont boven de editor de balk **Back to thread**, waarmee je direct terugschakelt naar de volledige chat.

### `Second Brain` en Git-sync (teststappen uit PR 5 + sync)
- **Map kiezen**: de Windows-mapkiezer (`Choose...`) en **Use this folder** werken; een map binnen een code-repository wordt geweigerd, terwijl een eigen Git-repo voor de Second Brain zelf wel wordt geaccepteerd en automatisch Git-sync start.
- **Notities maken, bewerken en zoeken**: nieuwe notities opslaan, bewerken en direct terugvinden via de SQLite FTS5-zoekbalk met gemarkeerde treffers.
- **Notities verplaatsen**: via het **Move**-dropdownmenu naast **Edit** verplaatst een notitie schoon tussen een project en `Shared by all projects` (inclusief bijgewerkte frontmatter en FTS5-index).
- **Schijfconflict bij bewerken (PR 5 stap 6)**: als een notitie op schijf wijzigt terwijl je op de pagina aan het typen bent, weigert **Save** te overschrijven en toont de waarschuwing met **Keep both**, **Keep mine** en **Keep the other**; **Keep both** bewaart beide versies zonder tekstverlies.
- **Agents die zelf een feit bewaren + Undo (PR 5 stap 4)**: via Zed's ingebouwde loopback HTTP MCP-server (`second-brain`) riep een agent live `add_fact` aan (`"remember that work goes to dev"`). Dat schreef direct naar `shared/memory/facts.md`, toonde de melding `Added to Second Brain: Work goes to dev.` met knop **Undo**, en verscheen onder tab **Added by agents**. Klikken op **Undo** verwijderde het feit (en het lege bestand) direct en markeerde de kaart als `Undone` met knop **Put back**.
- **Agent-wijzigingsvoorstel wacht op goedkeuring (PR 5 stap 5)**: bij het verzoek om het feit te wijzigen riep de agent `propose_change` aan. `facts.md` bleef ongewijzigd, er verscheen een melding met **Review**, en op **Added by agents (1)** stond het voorstel onder **Waiting for you** (`Now` / `Becomes`) met **Decline** en **Approve**. Klikken op **Decline** wees het netjes af.
- **Git-syncstatus en knop `Sync now`** (getest met uitsluitend lokale test-repo's: lokale bare remote + twee lokale clones, zonder GitHub-repo):
  - De kopbalk toont een gekleurde statusstip (`Synced · Just now`, `Syncing…`, `Offline`, `conflict(s)` of `blocked (secret)`) naast de knop **Sync now** (en valt terug op `On this PC only` bij een gewone map zonder `.git`).
  - **Sync now** committe en pushte alle gemaakte, verplaatste en conflict-kopie-notities naar de lokale bare remote, en haalde na een push vanuit een tweede lokale clone de nieuwe notitie direct live binnen in de notitielijst.

### `Local Agents` (`Models` en `Server`)
- **Hardware-detectie**: herkent op Windows zowel systeemgeheugen als de NVIDIA-GPU (via `nvidia-smi`, zonder opflitsend consolevenster) en toont de geheugenbalk met `Fits` / `Might fit, tight` / `Too big`.
- **Tab `Models`**:
  - Hugging Face-modellen worden geladen; filters (**All**, **Installed**, **Not Installed**, **Fits**) werken.
  - **Versions** klapt kwantisaties en groottes netjes uit zonder kaarten eronder te overlappen.
  - Dropdown **Engine: llama.cpp** opent correct.
  - Per geïnstalleerd model klapt **Settings** uit met **Context size** (`Auto`, `32K`, `64K`, `128K`, ...) en **Thinking** (`Default`, `Off`, `On` of model-specifieke denkniveaus).
  - Zonder gevonden `llama-server` toont **Start llama.cpp** een duidelijke foutbalk met sluitknop.
- **Tab `Server`**:
  - Wisselen tussen **This PC** en **Another PC** werkt.
  - **Start with Zed**, **Allow other PCs**, **Port** en **Sleep when not used** (`Never`, `15 min`, `30 min`, `1 hour`) werken; bij **Allow other PCs** wordt automatisch het lokale netwerkadres met **Copy**-knop getoond.
  - **API key** -> **Generate** maakt een sleutel aan en toont **Show**, **Copy** en **Change** zonder de sleutel in `settings.json` op te slaan.
  - **Start**, **Restart** (na wijzigen van een instelling terwijl de server draait) en **Stop** starten, herstarten en beëindigen `llama-server.exe` schoon op Windows zonder achterblijvende processen.

### Tests van alle aangepaste crates
Alle unit- en integratietests van alle 13 aangepaste/nieuwe crates slagen op Windows:

| Crate | Resultaat |
| --- | --- |
| `llama_cpp` | 10 geslaagd, 0 mislukt |
| `language_models` | 162 geslaagd, 0 mislukt |
| `settings_content` | 55 geslaagd (incl. 1 integratie + 2 doctests), 1 genegeerd, 0 mislukt |
| `zed_actions` | Gecompileerd (geen eigen tests) |
| `second_brain` | 49 geslaagd (19 unit, 12 `agent_writes`, 7 `git_sync`, 11 `integration`), 0 mislukt |
| `second_brain_ui` | 10 geslaagd (incl. verplaatsen en lokale Git-sync), 0 mislukt |
| `left_menu` | 3 geslaagd, 0 mislukt |
| `settings_ui` | 73 geslaagd, 0 mislukt |
| `title_bar` | 8 geslaagd, 0 mislukt |
| `workspace` | 320 geslaagd, 0 mislukt |
| `sidebar` | 179 geslaagd, 0 mislukt |
| `agent_ui` | 634 geslaagd, 0 mislukt |
| `zed` | 155 geslaagd, 1 genegeerd, 0 mislukt |

## Wat niet werkt of aandachtspunten

- **Review-melding bovenaan `README.md`**: staat nog bovenaan `README.md` omdat de vaste regel in `AGENTS.md` verbiedt dat een AI-agent die twee regels zelf verwijdert. Verwijder ze handmatig bij je eigen review vóór het mergen.
- **Geen losse `llama.cpp`-server of `.gguf`-model op deze pc**: tijdens de test was op deze Windows-pc geen officiële standalone `llama-server.exe` en geen lokaal `.gguf`-testmodel aanwezig (en er zijn geen grote modellen gedownload). De intern meegeleverde `llama-server.exe` van Ollama startte wel vanuit Zed, maar stopte direct met `failed to initialize router models: subprocess is not enabled on this build` — Zed toonde die foutmelding netjes uit `llama-server.log`. De volledige **Start** -> **Running** -> **Restart** -> **Stop**-cyclus is daarnaast end-to-end geverifieerd met een kleine lokale mock-`llama-server.exe`.
- **Agent-test met lokale mock-LLM**: de live agent-stappen uit PR 5 (`add_fact` en `propose_change`) liepen door de echte in-process `second-brain` HTTP MCP-server en Zed's Agent Panel, aangestuurd door een kleine lokale mock-LLM-server (zonder cloud-API-sleutels of externe server).
- **Review-melding na afwijzen op pagina**: de toast `... wants to change your Second Brain` verdwijnt niet automatisch wanneer je het voorstel direct op de tab **Added by agents** afwijst (je kunt hem wel met `×` sluiten).
- **Andere engines**: in de dropdown **Engine: llama.cpp** zijn `Ollama (later)` en `LM Studio (later)` nog bewust uitgeschakeld.
- **Bouwen met Visual Studio Build Tools**: initialiseer eerst de MSVC x64-omgeving via `vcvars64.bat` (of de Developer PowerShell) en stel zo nodig `ZED_RC_TOOLKIT_PATH` in.
- **Melding over `zed-cli` in dev-build**: als alleen de `zed`-binary gebouwd is, logt de debug-build bij het starten eenmalig `Error: could not find zed-cli ...` op stderr (onschadelijk).
- **Sleutelopslag in dev-builds**: een dev-build schrijft API-sleutels standaard in platte tekst naar `development_credentials` in de config-map. Stel `ZED_DEVELOPMENT_USE_KEYCHAIN=1` in zodra je echte sleutels gebruikt.

## Opgeloste fouten (aparte commit per fout)

1. **`zed`: ontbrekende `"left_menu"`-namespace in `test_action_namespaces`** — toegevoegd aan de verwachte lijst in `crates/zed/src/zed.rs`.
2. **`agent_ui`: overlappende modelkaarten bij uitklappen van `Versions` of `Settings`** — `.flex_none()` toegevoegd aan `card_frame` en aan de banners/geheugenbalk in `LocalAgentsPage`.
3. **`sidebar`: vastlopen in Thread History (`Archive`)** — `render_sidebar_header` blijft zichtbaar in `SidebarView::Archive` wanneer het linkermenu actief is.
4. **`title_bar`: geen knop om linkermenu te heropenen over een volledige pagina** — heropen-knop toegevoegd in de titelbalk wanneer het linkermenu dicht is over een pagina die de statusbalk verbergt.
5. **`zed`: ontbrekende `"second_brain"`-namespace in `test_action_namespaces`** — toegevoegd aan de verwachte lijst in `crates/zed/src/zed.rs`.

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
| Eigen debug-build (`target\debug\zed.exe`) | Direct na opstarten | ~226–245 MB | ~133–146 MB |
| Eigen debug-build (`target\debug\zed.exe`) | Na volledige test van `Local Agents` + server-cyclus | ~278 MB | ~185 MB |
| Eigen debug-build (`target\debug\zed.exe`) | Na volledige test van `Second Brain` (FTS5 + watcher + HTTP MCP-server + Git-sync + agent-chat) | ~283 MB | ~147 MB |
| Gewone Zed (`Zed.exe`, hoofdproces) | Gelijktijdig actief | ~520–621 MB | ~701–932 MB |
| Gewone Zed (`Zed.exe`, helperproces) | Gelijktijdig actief | ~17 MB | ~5 MB |
| **Totaal (beide samen)** | **Na volledige UI-tests** | **~826–916 MB** | **~1.010–1.084 MB** |

De eigen debug-build voegt naast de gewone Zed dus ruwweg **230–285 MB Working Set** (~135–185 MB Private Memory) toe (exclusief eventuele language servers of geladen lokale modellen).
