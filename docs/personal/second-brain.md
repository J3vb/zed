# Voorstel: Ingebouwde Lokale Second Brain in deze Zed-fork

## 1. Doel, vaststaande keuzes en randvoorwaarden

Dit document beschrijft het ontwerp voor een **lokale second brain**, ingebouwd in deze Zed-fork: notities en geheugen voor al je projecten die **Claude**, **Codex**, **Antigravity** en een **lokaal model via `llama.cpp`** allemaal kunnen **lezen, doorzoeken en aanvullen**.

### Vaststaande ontwerpkeuzes

1. **Ingebouwd in Zed (vast linkermenu) + eigen crate:** de second brain wordt een eigen onderdeel in een vast linkermenu in deze Zed-fork. De code leeft zoveel mogelijk in één **nieuwe eigen crate** (bijv. `crates/second_brain`), zodat upstream Zed-updates makkelijk over te nemen blijven.
2. **Toegang via MCP voor alle agents:** Claude, Codex, Antigravity en het lokale `llama.cpp`-model benaderen de second brain via MCP, idealiter via **één gedeeld lokaal proces** dat door Zed wordt meegeleverd en gestart.
3. **Gewone Markdown in één aparte privé-GitHub-repo:** alle notities staan als gewone `.md`-bestanden in één losse privé-GitHub-repo (volledig los van deze publieke Zed-fork), met een eigen map per project en een gedeelde map.
4. **Git-sync tussen desktop en laptop:** desktop (**Windows x64**) en laptop (**Windows ARM64**) blijven synchroon via Git, werken ook offline, en lossen conflicten op zonder ooit tekst te verliezen (ook bij gelijktijdige bewerkingen door twee agents).
5. **Strenge secret-controle vóór elke commit:** sleutels, tokens en wachtwoorden worden automatisch tegengehouden vóórdat ze ooit gecommit of gepusht kunnen worden.

### Overige harde eisen

- **100% lokaal:** geen Docker, geen WSL, geen verplichte cloud-AI of externe notitiediensten (alleen je eigen privé-GitHub-repo voor Git-sync).
- **Zo weinig mogelijk geheugen:** naast een lokaal LLM via `llama.cpp` moet de overhead minimaal blijven.
- **Geen sleutels of persoonlijke gegevens in deze publieke Zed-fork:** lokale paden, tokens en notities staan nooit in deze repository.

> **Opmerking over geheugencijfers:** omdat er nog geen code gebouwd of geprofiled is, zijn **alle geheugencijfers in dit document geschat** (expliciet gemarkeerd als *(geschat)*). In het MVP-stappenplan is een expliciete meetstap opgenomen om deze op Windows x64 en ARM64 te vervangen door gemeten waarden.

---

## 2. Wat deze Zed-codebase al biedt (en waar de aansluitpunten zitten)

### 2.1 Vast linkermenu, Docks en Panels

Zed heeft aan de linkerkant twee UI-oppervlakken:

- **Left Dock (`DockPosition::Left`):** gedefinieerd in `crates/workspace/src/dock.rs` (`trait Panel`, `Dock`, `DockPosition::Left`). Hierin leven `ProjectPanel`, `OutlinePanel`, `GitPanel` en `DebugPanel`. Alle panels worden centraal geladen in `initialize_panels` in `crates/zed/src/zed.rs`, en de crate-initialisatie gebeurt in `crates/zed/src/main.rs` (vergelijkbaar met `journal::init(app_state.clone(), cx)`).
- **Workspace Sidebar (`crates/sidebar/src/sidebar.rs`):** de multi-workspace en threads-zijbalk, geregistreerd via `multi_workspace.register_sidebar(...)` in `crates/zed/src/zed.rs`.

**Belangrijk voor upstream-onderhoud:** `crates/sidebar/src/sidebar.rs` is ruim 8.700 regels lang en verandert regelmatig in upstream Zed. Door de Second Brain te bouwen als een eigen `workspace::Panel` in `crates/second_brain` (standaard op `DockPosition::Left`, met vaste knop in de linkerbalk/dock-rail), blijven de wijzigingen in bestaande Zed-bestanden beperkt tot een handvol registratieregels in:

- `Cargo.toml` (workspace member + dependency)
- `crates/zed/Cargo.toml` (dependency op `second_brain`)
- `crates/zed/src/main.rs` (`second_brain::init(...)` en optioneel een vroege CLI-flag vóór GPUI-start, analoog aan `sandbox::run_sandbox_launcher_if_invoked()`)
- `crates/zed/src/zed.rs` (2–3 regels in `initialize_panels` om `SecondBrainPanel` toe te voegen aan `DockPosition::Left`)

Als de eigen instellingen (zoals lokaal pad naar de privé-notities-repo en poort/sync-voorkeuren) in een eigen lokaal JSON-bestand worden opgeslagen (bijv. `%APPDATA%\Zed\second_brain.json`), hoeft zelfs `crates/settings_content` niet te worden aangepast.

### 2.2 MCP-servers (Context Servers), meeleveren en delen

Zed heeft uitgebreide MCP-ondersteuning in de codebase:

- **Client-protocol & transport:**
  - `crates/context_server/src/context_server.rs` (`ContextServer::stdio`, `ContextServer::http`)
  - `crates/context_server/src/protocol.rs` (`ModelContextProtocol`, `ServerCapability`)
  - `crates/context_server/src/transport/stdio_transport.rs` en `crates/context_server/src/transport/http.rs` (Streamable HTTP met `Mcp-Session-Id`, `MCP-Protocol-Version` en `Authorization: Bearer ...`)
  - `crates/context_server/src/types.rs` en `crates/context_server/src/oauth.rs`
- **Bestaande interne MCP-listener:**
  - `crates/context_server/src/listener.rs` bevat al een `McpServer`-bouwblok voor in-process JSON-RPC tool-afhandeling, maar bindt momenteel op een tijdelijke Unix domain socket (`UnixListener` in `tempfile`). Voor een vaste, door externe Windows-clients (Claude, Codex, Antigravity) aanspreekbare server is daarom een lokale **Streamable HTTP MCP-listener op `127.0.0.1:<poort>/mcp`** binnen `crates/second_brain` geschikter.
- **Beheer, registratie & tool-permissies:**
  - `crates/project/src/context_server_store.rs` (`ContextServerStore`)
  - `crates/project/src/context_server_store/registry.rs` (`ContextServerDescriptorRegistry::default_global(cx)` met `register_context_server_descriptor(...)` — laat een ingebouwde crate zichzelf programmatisch als context server aanmelden)
  - `crates/settings_content/src/project.rs` (`ContextServerSettingsContent`, `ContextServerCommand`) en `crates/project/src/project_settings.rs`
  - `crates/agent/src/tools/context_server_registry.rs` (`mcp:<server_id>:<tool_name>`, ondersteunt MCP **Tools** en **Prompts** plus `notifications/tools/list_changed`; MCP **Resources** en **Sampling** worden nog niet door Zed Agent gebruikt)
  - `crates/agent_ui/src/context_server_configuration.rs` en `crates/agent_ui/src/agent_configuration/configure_context_server_modal.rs`
  - Documentatie: `docs/src/ai/mcp.md`
- **Doorsturen naar externe agents (ACP):**
  - `crates/agent_servers/src/acp.rs` (`mcp_configurations_for_project`), `crates/agent_servers/src/acp/v1.rs` (`mcp_servers_for_project`, `mcp_server`) en `crates/agent_servers/src/acp/v2.rs` sturen geconfigureerde MCP-servers door naar ACP External Agents (Claude, Codex).
  - **Belangrijk detail uit `crates/agent_servers/src/acp/v1.rs`:** `Stdio` MCP-servers worden altijd doorgestuurd naar ACP-agents; `Http` MCP-servers worden alleen doorgestuurd als de externe agent `mcp_capabilities.http == true` meldt.
  - Documentatie: `docs/src/ai/external-agents.md`

### 2.3 Rules, Instructions, Skills en Journal

- **Rules → Instructions & Skills:** in deze Zed-versie is de oude `PromptStore` Rules Library (`crates/prompt_store/src/prompt_store.rs`, LMDB) vervangen door persoonlijke `AGENTS.md` (`paths::agents_file()` in `crates/paths/src/paths.rs`, op Windows `%APPDATA%\Zed\AGENTS.md`), project-instructies (`RULES_FILE_NAMES` in `crates/prompt_store/src/prompts.rs`, geladen via `crates/agent/src/agent.rs` en gerenderd via `crates/agent/src/templates.rs` + `crates/agent/src/templates/system_prompt.hbs`) en Skills, met automatische migratie in `crates/prompt_store/src/rules_to_skills_migration.rs`. Zie `docs/src/ai/rules.md` en `docs/src/ai/instructions.md`.
- **Skills:** `crates/agent_skills/agent_skills.rs`, `crates/agent_skills/global_skill_paths.rs`, `crates/agent_skills/builtin/create-skill/SKILL.md`, `crates/agent/src/tools/skill_tool.rs` en `crates/agent/src/global_skills.rs` (`~/.agents/skills/<naam>/SKILL.md`, 50 KB catalogusbudget, progressive disclosure). Zie `docs/src/ai/skills.md`. Geschikt voor een korte gebruiks-skill (`second-brain`), niet voor notitie-opslag.
- **Journal:** `crates/journal/src/journal.rs` en `crates/settings_content/src/settings_content.rs` (`JournalSettingsContent`) schrijven al gewone Markdown naar `<journal.path>/journal/YYYY/MM/DD.md`. Dit kan direct aansluiten op de `shared/journal/`-map in de privé-notities-repo.

### 2.4 Lokale modellen (`llama.cpp`) en redactie-hulpfuncties

- **`llama.cpp`-provider:** `crates/llama_cpp/src/llama_cpp.rs` (`http://localhost:8080`, single-model en router mode, tool calling via `tools`/`tool_choice`/`supports_tools`) en `crates/language_models/src/provider/llama_cpp.rs` (`LlamaCppLanguageModelProvider`). Een lokaal model in `llama.cpp` kan dus rechtstreeks binnen Zed Agent dezelfde MCP-tools aanroepen.
- **Bestaande redactie-patronen:** `crates/util/src/redact.rs` (`should_redact`, `redact_command`) herkent al gevoelige sleutel-suffixen (`KEY`, `TOKEN`, `PASSWORD`, `SECRET`, `PASS`, `CREDENTIALS`, `LICENSE`). Die conventie kunnen we uitbreiden voor de pre-commit secret-scanner.

---

## 3. Kan Zed de MCP-server meeleveren, starten en één proces delen?

**Ja.** Zed kan de MCP-server direct meeleveren, automatisch starten en als **één gedeeld proces** aan alle vier de clients aanbieden.

### Hoe één gedeeld proces werkt voor alle vier de clients

1. **Eén centrale server in Zed (`127.0.0.1:<poort>/mcp`):**
   - Bij het starten van Zed start `crates/second_brain` automatisch een lichte lokale **Streamable HTTP MCP-server** op `127.0.0.1:<vaste-poort>/mcp` (alleen loopback, nooit op `0.0.0.0`), beveiligd met een lokaal gegenereerd bearer-token in `%APPDATA%\Zed\second_brain.token` (user-only NTFS-rechten, buiten elke Git-repo).
   - Omdat deze server **in-process in Zed** draait, delen de Zed-UI (het linkermenu), de per-bestand schrijf-locks, de secret-scanner en de Git-sync-coördinator **exact hetzelfde geheugen en dezelfde wachtrij**. Er is **0 extra achtergrondproces** nodig terwijl Zed draait.
2. **Aansluiting van de vier clients op dat ene proces:**
   - **Zed Agent + lokaal `llama.cpp`-model:** verbindt direct met het lokale HTTP MCP-endpoint (of direct via de ingebouwde `ContextServerStore` + `ContextServerDescriptorRegistry`).
   - **Claude & Codex (via ACP in Zed of standalone):** clients met Streamable HTTP MCP verbinden direct met `http://127.0.0.1:<poort>/mcp` (met het lokale token).
   - **Antigravity:** verbindt met hetzelfde lokale HTTP MCP-endpoint `http://127.0.0.1:<poort>/mcp`.
3. **Dunne meegeleverde `stdio`-bridge + offline-Zed fallback (`second-brain-mcp.exe`):**
   - Niet elke MCP-client of ACP-agent meldt `mcp_capabilities.http == true` (`crates/agent_servers/src/acp/v1.rs`), en soms wil je Claude, Codex of Antigravity gebruiken terwijl Zed **niet** openstaat.
   - Daarom levert dezelfde crate `crates/second_brain` een tweede kleine binary (`second-brain-mcp.exe`, meegebouwd naast `zed.exe` in de fork) met twee korte modi:
     - **Proxy-modus (standaard als Zed draait):** leest JSON-RPC van `stdin`, stuurt 1-op-1 door naar `http://127.0.0.1:<poort>/mcp` en schrijft het antwoord naar `stdout`. Alle clients delen nog steeds **hetzelfde centrale proces in Zed** (locks, cache, sync).
     - **Standalone-fallback (als Zed gesloten is):** als `127.0.0.1:<poort>` niet bereikbaar is, bedient `second-brain-mcp.exe` de lokale Markdown-map direct (met dezelfde core-library uit `crates/second_brain`, incl. file lock, secret-scan en Git-sync).
     - **Extra subcommand `second-brain-mcp.exe scan-staged`:** wordt direct gebruikt door de Git `pre-commit` hook (zie sectie 6), zodat er geen losse Python/Node-runtime nodig is.

### Vergelijking van drie architecturen (binnen de vaststaande keuzes)

Alle drie varianten bouwen het vaste linkermenu in via een eigen crate `crates/second_brain` en gebruiken de aparte privé-GitHub-repo met gewone Markdown-bestanden, zonder Docker of WSL.

- **Aanpak A (In-process MCP-server in Zed + dunne `stdio`-bridge/fallback, Markdown-scan + optionele FTS5-cache):** kernlogica in `crates/second_brain`, HTTP MCP-server draait in Zed zelf; meegeleverde `second-brain-mcp.exe` alleen als `stdio`-proxy of fallback wanneer Zed dicht is.
- **Aanpak B (Zed-UI crate + losse permanente companion-daemon `second-braind.exe`):** Zed start en beheert een apart achtergrondproces dat blijft draaien (ook als Zed sluit); Zed's linkermenu communiceert via lokale HTTP/IPC met die daemon.
- **Aanpak C (Ingebouwde crate + lokale vector-DB & lokaal embeddingmodel + MCP-server):** zoals Aanpak A/B, maar uitgebreid met een lokale vectorstore (bijv. SQLite-vector/LanceDB) en lokaal embeddingmodel (bijv. tweede `llama.cpp`-server of ONNX Runtime) voor semantisch zoeken.

| Criterium | Aanpak A: In-process MCP in Zed + dunne `stdio`-bridge | Aanpak B: Losse companion-daemon gestart door Zed | Aanpak C: Lokale vector-DB + embeddings + MCP |
| --- | --- | --- | --- |
| **Geheugengebruik** *(alle cijfers geschat)* | **Laagst:** ~5–15 MB *(geschat)* extra binnen Zed; 0 extra proces voor HTTP-clients; ~3–8 MB *(geschat)* per tijdelijke `stdio`-proxy indien een client geen HTTP spreekt. | **Laag:** ~10–25 MB *(geschat)* voor de permanente daemon + ~3–8 MB *(geschat)* client-state in Zed; draait wel door na sluiten Zed. | **Hoog:** ~300 MB–1,5 GB+ *(geschat)* extra voor embeddingmodel, vectorindex en achtergrond-indexer naast `llama.cpp`. |
| **Hoeveel werk** | **Klein tot middel:** één crate `crates/second_brain` (core + GPUI-panel + dunne CLI-binary), directe in-memory koppeling met de UI. | **Middel:** extra proces-lifecycle (start/restart/crash-recovery op Windows), IPC-protocol tussen Zed-UI en daemon, plus versie-afstemming. | **Groot:** chunking, her-indexeren bij Git-pulls, modelbeheer voor embeddings en extra native dependencies. |
| **Zoeken** | **Goed & voorspelbaar:** exact, substring/regex, tags, frontmatter, project-scope en datum; later optioneel uitbreidbaar met een lokale, weggooibare SQLite FTS5-cache (BM25). | **Gelijk aan Aanpak A** (zelfde Markdown + optionele FTS5-cache). | **Breedst (semantisch + keyword):** vindt ook vage synoniemen, maar gevoeliger voor ruis, chunk-grenzen en verouderde embeddings na een `git pull`. |
| **Één gedeeld proces** | **Ja (wanneer Zed draait):** Zed-UI, `llama.cpp`, Claude, Codex en Antigravity delen 1 proces en 1 schrijf-lock; nette fallback als Zed dicht is. | **Ja (altijd):** ook als Zed dicht is, blijft 1 daemon actief voor externe CLI-agents. | **Ja (als daemon),** maar veel zwaarder om permanent in RAM te houden naast een lokaal LLM. |
| **Upstream Zed updates overnemen** | **Zeer makkelijk:** ~10–15 lijmregels in bestaande Zed-bestanden (`Cargo.toml`, `crates/zed/Cargo.toml`, `crates/zed/src/main.rs`, `crates/zed/src/zed.rs`); 99% leeft in `crates/second_brain`. | **Zeer makkelijk:** vergelijkbare minimale lijm in bestaande Zed-bestanden, iets meer packaging-werk voor de daemon. | **Redelijk tot lastig:** los in eigen crate te houden, maar zware native crates (ONNX/vector-C++-bindings) bemoeilijken de Zed-workspace-build en Windows ARM64-builds. |
| **Windows x64 & ARM64** | **Uitstekend:** pure Rust-crate, geen C/Python/Docker; compileert schoon voor zowel `x86_64-pc-windows-msvc` als `aarch64-pc-windows-msvc`. | **Goed:** zelfde Rust-targets, alleen extra Windows-procesbeheer (Job Objects / netjes afsluiten). | **Kwetsbaarder op ARM64:** native vector-extensies en ML-runtimes breken sneller op Windows ARM64. |

---

## 4. Privé-GitHub-repo, mapstructuur en multi-project werking

### 4.1 Scheiding tussen publieke Zed-fork en privé-notities-repo

- Deze publieke Zed-fork bevat **alleen** de generieke functionaliteit (en later de crate `crates/second_brain`), zonder gebruikerspaden, projectnamen, notities of tokens.
- Alle persoonlijke en projectnotities staan in **één aparte privé-GitHub-repo** (bijv. lokaal gekloond op `%USERPROFILE%\second-brain` of een andere zelfgekozen map op desktop en laptop).
- De koppeling op elke machine staat alleen lokaal in `%APPDATA%\Zed\second_brain.json` (buiten beide repos).

### 4.2 Mapindeling in de privé-notities-repo

```text
second-brain/                       # Aparte privé-GitHub-repo
├── .gitignore                      # Negeert .cache/, .env*, *.key, *.pem, enz.
├── .githooks/
│   └── pre-commit                  # Verplichte lokale secret-controle vóór elke commit
├── _meta/
│   └── projects.yaml               # Project-slugs, beschrijvingen en git-remote-patronen
├── shared/                         # Gedeelde map over alle projecten heen
│   ├── memory/                     # Vaste voorkeuren, werkwijze, algemene afspraken
│   ├── notes/                      # Cross-project notities, naslag, checklists
│   ├── journal/                    # YYYY/MM/DD.md (compatibel met Zed Journal)
│   └── inbox/                      # Snelle ruwe aantekeningen om later te ordenen
└── projects/
    ├── <project-a>/
    │   ├── project.md              # Korte samenvatting, status, belangrijkste links/beslissingen
    │   ├── memory/                 # Project-specifieke afspraken, valkuilen, beslissingen
    │   ├── notes/                  # Ontwerpnotities, onderzoek, debugging-logs
    │   └── journal/                # Optionele project-specifieke dagnotities
    └── <project-b>/
        └── ...
```

Elke notitie gebruikt compacte YAML-frontmatter:

```markdown
---
title: Korte duidelijke titel
project: <project-a>
tags: [architectuur, windows]
updated: 2026-12-27T12:00:00Z
updated_by: codex
---

Inhoud in gewone Markdown...
```

### 4.3 Hoe een agent weet bij welk project hij hoort

De MCP-server bepaalt het actieve project via een vaste, deterministische volgorde van 4 stappen:

1. **Expliciet opgegeven in de tool-aanroep (`project: "<slug>"`):** wint altijd.
2. **Projectkoppeling via Git-remote (aanbevolen voor desktop + laptop):**
   - Binnen Zed geeft het Second Brain-onderdeel de actieve werkmap van de workspace automatisch mee.
   - Externe agents (Claude, Codex, Antigravity) geven hun werkmap (`cwd`) mee via MCP `roots` of een optioneel `cwd`-argument.
   - De server leest (alleen-lezen) de genormaliseerde `git remote origin` van die werkmap (bijv. `github.com/eigenaar/mijn-app`, zonder tokens/credentials) en zoekt de bijbehorende `slug` op in `_meta/projects.yaml`:

```yaml
projects:
  mijn-app:
    name: Mijn App
    remotes:
      - github.com/eigenaar/mijn-app
    aliases:
      - mijn-app
      - myapp
```

   - **Groot voordeel:** omdat de koppeling op de **Git-remote** (en niet op een absoluut Windows-pad) zit, werkt projectherkenning **identiek op zowel de Windows x64 desktop als de Windows ARM64 laptop**, ook als projecten op verschillende schijfletters of mappen staan.
3. **Lokale pad-override (voor projecten zonder Git-remote):** in het machine-lokale bestand `%APPDATA%\Zed\second_brain.json` kun je optioneel een lokaal map-pad aan een project-slug koppelen, zonder dat lokale paden in de Git-repo terechtkomen. Eventueel mag een privé-project ook een licht `.second-brain.json` bestand met alleen `{"project": "<slug>"}` bevatten.
4. **Veilige fallback:** kan de server geen project herleiden, dan:
   - doorzoekt hij bij *lezen/zoeken* standaard `shared/` + alle projecten (met duidelijk label per resultaat);
   - weigert hij bij *schrijven* om zomaar in een willekeurig project te schrijven en kiest expliciet `shared/` (of `shared/inbox/`) óf vraagt de agent om eerst `project` te kiezen via `list_projects()`.

### 4.4 Hoe een agent ook in andere projecten kan zoeken

Elke zoek- en lijsttool krijgt een heldere `scope`-parameter en een compacte project-catalogus:

- **`list_projects()`:** geeft alle bekende projecten terug (`slug`, naam, eerste paar regels van `project.md`, aantal notities), zodat een agent eerst kan zien welke projecten bestaan zonder alles in zijn context te laden.
- **`search_notes(query, scope?, tag?, folder?, limit?)`:**
  - `scope: "current"` *(standaard)* — doorzoekt het herkende huidige project + `shared/` (resultaten uit het huidige project ranken hoger).
  - `scope: "shared"` — alleen `shared/`.
  - `scope: "project:<slug>"` — gericht zoeken in één specifiek ander project.
  - `scope: "all"` — doorzoekt `shared/` en **alle** mappen onder `projects/*`, en retourneert bij elke treffer expliciet `project`, relatief `path`, `title`, `tags` en een korte snippet.
- **`read_note(path, max_chars?)`:** kan elk bestand binnen `shared/` of `projects/<slug>/` lezen (handig zodra `search_notes(..., scope: "all")` een relevante notitie uit een ander project vindt).
- **Schrijfbescherming over projectgrenzen heen:** `write_note` en `append_note` schrijven standaard alleen naar het huidige project of `shared/`. Schrijven naar een *ander* project vereist expliciet `project: "<ander-project>"`, zodat een agent niet per ongeluk notities in het verkeerde project wegschrijft.

---

## 5. Git-synchronisatie tussen desktop (Windows x64) en laptop (Windows ARM64)

### 5.1 Wanneer wordt er opgehaald en gepusht?

Alle Git-acties lopen door **één seriële sync-coördinator** in `crates/second_brain` (nooit twee `git`-commando's tegelijk op dezelfde repo):

- **Ophalen (`git fetch` + veilige integratie):**
  1. Direct bij het starten van Zed (als er netwerk is).
  2. Periodiek op de achtergrond (bijv. elke 5 minuten een lichte `git fetch`; alleen integreren als er nieuwe remote commits zijn).
  3. Vlak vóór een handmatige klik op **Sync** in het linkermenu.
  4. Optioneel vlak vóór een schrijf-batch als de laatste `fetch` meer dan 2 minuten oud is (met korte timeout, bijv. 2–3 seconden, zodat schrijven nooit traag wordt).
- **Committen en pushen:**
  1. **Lokaal committen (debounced, bijv. 5–10 seconden na de laatste wijziging):** na het slagen van de pre-commit secret-scan worden gewijzigde bestanden gecommit met een herleidbare melding, bijv. `sb(mijn-app): append memory/decisions.md [claude]`.
  2. **Pushen (debounced, bijv. 15–30 seconden na commit, of direct via Sync-knop):** eerst `fetch` + integratie als remote voorloopt, daarna `git push`.
  3. **Bij afsluiten van Zed:** laatste snelle flush (commit + push met korte timeout van bijv. 3 seconden; lukt dat niet, dan blijft de lokale commit bewaard voor de volgende sessie).

### 5.2 Wat gebeurt er zonder internet (offline)?

- **Volledig doorwerken:** lezen, zoeken, nieuwe notities maken, bestaande notities bewerken en het linkermenu blijven 100% lokaal werken zonder vertraging.
- **Lokale commits gaan gewoon door:** elke wijziging gaat eerst door de lokale secret-scanner en wordt lokaal gecommit.
- **Push wordt gepauzeerd, geen fout-spam:** als `fetch` of `push` faalt door gebrek aan netwerk, zet de sync-coördinator de status in het linkermenu op `Offline (N lokale commits klaar)` en gebruikt exponentiële backoff voor herpogingen.
- **Automatisch inhalen:** zodra desktop of laptop weer online komt, haalt de eerstvolgende sync de remote commits op, integreert ze veilig (zie 5.3) en pusht de lokale commits.

### 5.3 Conflicten oplossen zonder ooit tekst te verliezen

Er zijn twee verschillende situaties die elk een eigen bescherming krijgen:

#### A. Twee agents (of gebruiker + agent) passen tegelijk dezelfde notitie aan op dezelfde machine

1. **Eén proces + per-bestand lock:** doordat alle agents via het ene centrale MCP-proces praten, verwerkt de server schrijfacties op hetzelfde bestand **strikt na elkaar** via een per-pad lock (aangevuld met een korte OS-file-lock voor de standalone fallback als Zed dicht is).
2. **Atomisch schrijven:** nieuwe inhoud gaat eerst naar een tijdelijk bestand in dezelfde map en wordt daarna atomisch hernoemd over het doelbestand — er ontstaat nooit een half-geschreven `.md`-bestand.
3. **Veilige `append_note`:** voor dagboeken, logs en korte geheugentoevoegingen voegt `append_note` altijd onder de lock een nieuw blok (met tijdstempel en bron-agent) toe aan het einde van het bestand. Twee gelijktijdige agents overschrijven elkaar dus **nooit**.
4. **Optimistic concurrency bij volledige bewerking (`write_note`):**
   - `read_note` geeft een korte `revision` (SHA-256-hash van het bestand) terug.
   - Bij `write_note` op een bestaand bestand geeft de agent `expected_revision` mee.
   - Als het bestand intussen door een andere agent of in de Zed-editor is gewijzigd:
     - probeert de server géén blinde overschrijving;
     - geeft hij een duidelijke `revision_conflict`-reactie terug met de nieuwe inhoud en nieuwe `revision`, zodat de agent kan herlezen en zijn wijziging netjes kan samenvoegen;
     - als een agent zonder `expected_revision` wil forceren, maakt de server automatisch een bewaarkopie (`<naam>.conflict-<YYYYMMDD-HHMMSS>-<agent>.md`) zodat de andere versie nooit verloren gaat.

#### B. Desktop (x64) en laptop (ARM64) wijzigden offline of tegelijk hetzelfde bestand (Git-conflict)

1. **Schone integratie proberen:** bij `sync` voert de coördinator `git fetch origin` uit en probeert eerst een schone `git rebase origin/main` (of 3-weg merge). Als beide machines verschillende bestanden of losse delen van een bestand hebben aangepast, lost Git dit automatisch en zonder conflict op.
2. **Slimme merge voor append-only bestanden (`journal/` en `memory/`):** als twee machines allebei nieuwe blokken onderaan hetzelfde dagboek- of geheugenbestand hebben toegevoegd, kunnen beide toevoegingen via een blok-gebaseerde samenvoeging (union-strategie met datum/apparaat-kop) onder elkaar bewaard blijven zonder dat er één regel verdwijnt.
3. **Echte inhoudelijke conflicten — altijd verliesvrij via conflict-kopie:**
   - Als Git op een notitie `X.md` een echt conflict meldt (dezelfde alinea is op desktop én laptop anders herschreven):
     1. De rebase wordt niet half afgebroken achtergelaten en er blijven **geen** `<<<<<<<` merge-markers in je leesbare notitie staan.
     2. De remote versie blijft intact op `X.md` en de lokale concurrerende versie wordt **volledig bewaard** naast het origineel als `X.conflict-<YYYYMMDD-HHMM>-<apparaatnaam>.md` (met in de frontmatter `conflict_of: X.md`).
     3. Beide bestanden worden gecommit en gepusht, zodat de sync nooit vastloopt.
     4. In het Second Brain-linkermenu verschijnt een duidelijke badge (`1 conflict om te bekijken`). Eén klik opent beide bestanden in Zed's diff-weergave, waarna je zelf de gewenste regels samenvoegt en de `.conflict-*.md` verwijdert.

---

## 6. Controle tegen sleutels en wachtwoorden vóór elke commit

Om te garanderen dat geheimen **nooit** in de privé-notities-repo (en zeker niet op GitHub) belanden, bouwen we een **vierlaagse blokkade** die volledig lokaal werkt op Windows x64 en ARM64.

### Laag 1 — Directe poortwachter bij elke MCP-schrijfactie

Vóórdat `write_note` of `append_note` iets op schijf schrijft, draait de ingebouwde Rust secret-scanner over titel, frontmatter en inhoud. Bij een treffer wordt het schrijven geweigerd met een melding welk patroon op welke regel is gevonden — **zonder** het geheime stuk tekst zelf in logs of foutmeldingen te herhalen.

### Laag 2 — Verplichte pre-commit controle in Zed's Git-sync

Vóórdat de sync-coördinator `git commit` uitvoert, scant hij **alle staged wijzigingen** (`git diff --cached`) nogmaals met dezelfde scanner (dit vangt ook tekst die je handmatig in Zed of een andere editor in een notitie hebt geplakt). Bij een treffer:
- wordt de commit **hard afgebroken**;
- wordt er **niet gepusht**;
- verschijnt een directe waarschuwing in het Second Brain-linkermenu met bestandsnaam, regelnummer en reden.

### Laag 3 — Echte Git `pre-commit` hook (vangt ook handmatige terminal-commits)

In de privé-notities-repo staat een versiebeheerde hook onder `.githooks/pre-commit` (eenmalig geactiveerd met `git config core.hooksPath .githooks` tijdens setup op desktop en laptop):
- Roept direct onze eigen native binary aan: `second-brain-mcp.exe scan-staged` (exit code `0` = veilig, `1` = geblokkeerd).
- Optioneel kan dezelfde hook als tweede controle ook `gitleaks protect --staged --no-banner` aanroepen (als `gitleaks` geïnstalleerd is; beschikbaar als native Windows-binary).
- Zo wordt ook een handmatige `git commit` in PowerShell of via Zed's Git-panel automatisch geblokkeerd.

### Laag 4 — Wat de scanner controleert (plus GitHub-vangnet)

1. **Bekende sleutel- en tokenpatronen (regex):**
   - Provider-keys zoals OpenAI (`sk-...`), Anthropic (`sk-ant-...`), Google/Gemini (`AIza...`), GitHub (`ghp_`, `gho_`, `github_pat_`), AWS (`AKIA...`, `ASIA...`), Slack (`xox...`), Stripe (`sk_live_`, `rk_live_`), HuggingFace (`hf_...`).
   - Private keys (`-----BEGIN ... PRIVATE KEY-----`).
   - Verbindingsstrings met wachtwoord (`postgres://`, `mysql://`, `mongodb+srv://`, `https://user:pass@`).
   - JWT's en `Authorization: Bearer <token>` headers.
2. **Verdachte sleutel-waarde-regels:** analoog aan Zed's eigen `crates/util/src/redact.rs` (`should_redact`): namen eindigend op `KEY`, `TOKEN`, `PASSWORD`, `SECRET`, `PASS`, `CREDENTIALS`, `LICENSE` gevolgd door `=` of `:` en een echte waarde (geen korte placeholder zoals `<TOKEN>` of `REDACTED`).
3. **Hoge-entropie detectie (Shannon-entropie):** blokkeert lange ongewone token-achtige strings (bijv. ≥ 24 tekens met hoge tekenvariatie) wanneer ze bij verdachte sleutelwoorden staan, met uitsluiting van gewone URL's, Git-hashes en UUID's om valse positieven laag te houden.
4. **Verboden bestandsnamen:** hard geblokkeerd in zowel `.gitignore` als de pre-commit scanner (`.env`, `.env.*`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `id_rsa`, `id_ed25519`, `*credentials*.json`, `*secrets*`).
5. **Veilige uitzondering voor valse positieven:** alleen expliciet en per regel door de gebruiker zelf toe te voegen via een marker zoals `<!-- sb-allow-nonsecret -->` (de MCP-schrijftools weigeren het automatisch invoegen van deze marker door agents).
6. **Laatste server-side vangnet:** op de privé-GitHub-repo zelf **Secret Scanning + Push Protection** aanzetten (voor zover ondersteund op het GitHub-account).

---

## 7. Aanbeveling

**Kies Aanpak A:** bouw de second brain in als **één nieuwe eigen crate `crates/second_brain`** in deze Zed-fork, gekoppeld met minimale lijmregels (~10–15 regels) aan Zed's vaste linker-dock (`DockPosition::Left`), met:

1. **Gewone Markdown-bestanden** in één aparte privé-GitHub-repo (`shared/` + `projects/<slug>/` + `_meta/projects.yaml`).
2. **Eén in-process Streamable HTTP MCP-server in Zed** (`127.0.0.1:<poort>/mcp` met lokaal bearer-token buiten de repo) zodat de Zed-UI, Zed Agent + `llama.cpp`, Claude, Codex en Antigravity **één gedeeld proces** en één schrijf-/sync-wachtrij delen.
3. **Eén kleine meegeleverde binary `second-brain-mcp.exe`** uit dezelfde crate voor:
   - `stdio`-proxy naar het lopende Zed-proces (voor clients of ACP-agents die alleen `stdio` MCP spreken);
   - automatische standalone-fallback wanneer Zed niet openstaat;
   - de lokale Git `pre-commit` secret-scanner (`second-brain-mcp.exe scan-staged`).
4. **Verliesvrije Git-sync** tussen desktop (Windows x64) en laptop (Windows ARM64) met offline-wachtrij, per-bestand locks, `expected_revision`-check en `.conflict-*.md`-kopieën bij echte conflicten.
5. **Vierlaagse secret-beveiliging** vóór elke schrijfactie en vóór elke Git-commit.

Deze opzet voldoet aan alle vaststaande keuzes, houdt het geheugengebruik zo laag mogelijk naast `llama.cpp` (~5–15 MB extra binnen Zed, *geschat*), draait 100% native op Windows x64 en ARM64 zonder Docker/WSL, en houdt upstream Zed-updates vrijwel conflict-vrij.

---

## 8. Kleine eerste versie (MVP) in concrete stappen

### Stap 1 — Privé-notities-repo en basisstructuur klaarzetten (handmatig, buiten deze fork)

- Maak één nieuwe privé-GitHub-repo aan en kloon deze op een vaste eigen map op desktop (x64) en laptop (ARM64), volledig buiten deze Zed-fork.
- Richt de basismappen in (`_meta/projects.yaml`, `shared/{memory,notes,journal,inbox}/`, `projects/`), plus `.gitignore` (blokkeert `.env*`, `*.key`, `*.pem`, `.cache/`) en `.githooks/pre-commit`.
- Activeer lokaal `git config core.hooksPath .githooks`.

### Stap 2 — Nieuwe crate `crates/second_brain` opzetten (core + secret-scanner + MCP)

Bouw de volledige kern los van Zed's UI in `crates/second_brain`:
- **Opslag & project-resolutie:** veilige pad-validatie binnen de root-map, frontmatter-parsing, projectherkenning via expliciete parameter / `git remote origin` in `_meta/projects.yaml` / lokale override, en `scope`-zoekfunctie (`current`, `shared`, `project:<slug>`, `all`).
- **Secret-scanner:** regex-patronen + suffix-check (geïnspireerd op `crates/util/src/redact.rs`) + entropie-check + verboden bestandsnamen, direct beschikbaar als bibliotheekfunctie én als CLI-subcommand `second-brain-mcp.exe scan-staged`.
- **MCP-server (alleen MCP Tools, compacte outputs voor `llama.cpp`):**
  - `list_projects()`
  - `search_notes(query, scope?, tag?, folder?, limit?)`
  - `list_notes(scope?, folder?, tag?, limit?)`
  - `read_note(path, max_chars?)` *(geeft `revision`-hash terug)*
  - `write_note(path, title, tags?, content, project?, expected_revision?)` *(atomisch + lock + secret-scan)*
  - `append_note(path, content, heading?, project?)` *(lock-veilig + secret-scan)*
- **Transport:** in-process Streamable HTTP MCP op `127.0.0.1:<poort>/mcp` met lokaal bearer-token + dunne `second-brain-mcp.exe` (`stdio`-proxy + fallback als Zed dicht is).

### Stap 3 — Minimale integratie in Zed + vast linkermenu

- Voeg `SecondBrainPanel` (implementeert `workspace::Panel`, standaard `DockPosition::Left`) toe in `crates/second_brain` met in v1 een overzichtelijke basis-UI:
  - projectwisselaar (`Gedeeld` + lijst uit `projects/`),
  - snelle zoekbalk en notitielijst (klikken opent het gewone `.md`-bestand in Zed's editor),
  - knop voor nieuwe notitie / vandaag in journal,
  - sync-statusindicator + **Sync nu**-knop + conflict-badge.
- Voeg alleen de minimale registratie toe in `Cargo.toml`, `crates/zed/Cargo.toml`, `crates/zed/src/main.rs` en `crates/zed/src/zed.rs`.
- Registreer de server in Zed (via `ContextServerDescriptorRegistry` of lokale configuratie) zodat Zed Agent (`llama.cpp`) en ACP-agents (Claude, Codex) hem direct zien.

### Stap 4 — Git-sync & verliesvrije conflict-afhandeling inbouwen

- Implementeer de seriële Git-sync-coördinator in `crates/second_brain`:
  - ophalen bij start + periodieke `fetch`,
  - debounced auto-commit (pas na `scan-staged`!) en debounced `push`,
  - stille offline-wachtrij zonder fout-spam,
  - automatische verliesvrije conflict-kopie (`<naam>.conflict-<timestamp>-<host>.md`) + zichtbare melding in het linkermenu met diff-actie in Zed.
- Test alle scenario's met geautomatiseerde integratietests: twee agents tegelijk op één notitie, offline werken + weer online komen, echt tekstconflict tussen twee clones, en geblokkeerde nep-API-key vóór commit (zowel via MCP als via handmatige `git commit`).

### Stap 5 — Bouwen, aansluiten en geheugen meten op Windows x64 én ARM64

- Bouw de fork + `second-brain-mcp.exe` op desktop (Windows x64) en laptop (Windows ARM64).
- Sluit alle vier de clients aan op hetzelfde lokale MCP-endpoint (of via de `stdio`-proxy):
  - **Zed Agent + `llama.cpp`** (in Zed),
  - **Claude** (ACP in Zed + standalone MCP-config),
  - **Codex** (ACP in Zed + standalone MCP-config),
  - **Antigravity** (lokale MCP-config).
- Voeg één korte lokale Skill (`~/.agents/skills/second-brain/SKILL.md`, buiten deze repo) toe met de spelregels (eerst zoeken, juiste project kiezen, kort samenvatten, nooit geheimen opslaan).
- **Meet daadwerkelijk geheugengebruik** (Private Bytes / Working Set op Windows x64 en ARM64 met 500–1.000 testnotities) en vervang de *(geschat)*-cijfers in dit document door echte metingen.

### Stap 6 — Optionele v2-uitbreidingen (pas wanneer nodig)

- Bij > 2.000 notities: voeg binnen `crates/second_brain` een lokale, altijd opnieuw op te bouwen **SQLite FTS5-cache** toe onder `<second-brain>/.cache/index.sqlite` (in `.gitignore`, nooit in Git) voor snellere BM25-zoekresultaten.
- Semantisch zoeken alleen overwegen als keyword + tags + FTS5 aantoonbaar tekortschieten en er voldoende RAM-ruimte is naast `llama.cpp`.
