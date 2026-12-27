# Voorstel: Lokale Second Brain voor Zed, Claude, Codex, Antigravity en `llama.cpp`

## 1. Doel en randvoorwaarden

Dit document beschrijft een voorstel voor een **lokale second brain** rond deze Zed-fork: een centrale plek voor notities, beslissingen en terugkerend geheugen die **Claude**, **Codex**, **Antigravity** en een **lokaal model via `llama.cpp`** allemaal kunnen **lezen, doorzoeken en aanvullen**.

### Harde eisen

- **Volledig lokaal:** alle notities, indexen en processen draaien lokaal op de eigen machine; geen cloud-opslag of verplichte externe diensten.
- **Geen Docker of WSL:** alles draait native op Windows.
- **Zo weinig mogelijk geheugen:** een lokaal LLM via `llama.cpp` gebruikt al veel RAM/VRAM; de second brain mag nauwelijks extra geheugen kosten.
- **Windows x64 en ARM64:** de oplossing moet zonder gedoe werken op zowel `x86_64-pc-windows-msvc` als `aarch64-pc-windows-msvc`.
- **Geen sleutels of persoonlijke gegevens in deze repo:** notities, persoonlijke paden, tokens en lokale gebruikersconfiguratie staan volledig buiten de Zed-repository.
- **Makkelijk bij te houden met upstream Zed:** zo min mogelijk (liefst nul) aanpassingen in Zed's kern-crates, zodat merges/rebases vanaf upstream Zed schoon blijven.

---

## 2. Wat deze Zed-codebase al biedt

Een inspectie van de huidige codebase laat zien dat Zed al een groot deel van de bouwblokken in huis heeft.

### 2.1 MCP-servers (Context Servers)

Zed heeft volledige ingebouwde ondersteuning voor het Model Context Protocol (MCP), zowel voor lokale `stdio`-servers als voor HTTP-servers:

- **Protocol & transport:**
  - `crates/context_server/src/context_server.rs` (`ContextServer::stdio`, `ContextServer::http`)
  - `crates/context_server/src/protocol.rs` (`ModelContextProtocol`, `InitializedContextServerProtocol`, `ServerCapability`)
  - `crates/context_server/src/transport/stdio_transport.rs` en `crates/context_server/src/transport/http.rs`
  - `crates/context_server/src/types.rs` en `crates/context_server/src/oauth.rs`
- **Beheer, instellingen & UI:**
  - `crates/project/src/context_server_store.rs` (`ContextServerStore`, ondersteunt `Custom`, `Extension` en `Http`)
  - `crates/settings_content/src/project.rs` (`ContextServerSettingsContent`, `ContextServerCommand`)
  - `crates/project/src/project_settings.rs` (`ContextServerSettings`)
  - `crates/agent_ui/src/context_server_configuration.rs` en `crates/agent_ui/src/agent_configuration/configure_context_server_modal.rs`
- **Tool-registratie & permissies in Zed Agent:**
  - `crates/agent/src/tools/context_server_registry.rs` registreert MCP-tools met het formaat `mcp:<server_id>:<tool_name>` en ondersteunt live herladen via `notifications/tools/list_changed`.
  - Documentatie: `docs/src/ai/mcp.md`.
- **Doorsturen naar externe agents (ACP):**
  - `crates/agent_servers/src/acp.rs` (`mcp_configurations_for_project`), `crates/agent_servers/src/acp/v1.rs` (`mcp_servers_for_project`, `mcp_server`) en `crates/agent_servers/src/acp/v2.rs` sturen in Zed geconfigureerde `stdio`- (en indien ondersteund HTTP-) MCP-servers mee naar ACP External Agents zoals **Claude** en **Codex**.
  - Documentatie: `docs/src/ai/external-agents.md`.

**Belangrijk technisch detail voor het ontwerp:** volgens `crates/agent/src/tools/context_server_registry.rs` en `docs/src/ai/mcp.md` ondersteunt Zed op dit moment MCP **Tools** en **Prompts**, maar gebruikt de agent-laag MCP **Resources** en **Sampling** nog niet actief. Alle lees-, zoek- en schrijfoperaties van de second brain moeten dus als **MCP Tools** worden aangeboden.

### 2.2 Rules en Instructions

In deze versie van Zed zijn de vroegere **Rules / Rules Library** vervangen door **Instructions** en **Skills**:

- **Migratie vanaf oude Rules Library:**
  - `crates/prompt_store/src/prompt_store.rs` (opslag in LMDB via `heed`)
  - `crates/prompt_store/src/rules_to_skills_migration.rs` migreert bestaande rules eenmalig en non-destructief:
    - standaard (always-on) rules → persoonlijke `AGENTS.md`
    - overige (on-demand) rules → globale skills in `~/.agents/skills/<slug>/SKILL.md` met `disable-model-invocation: true`
- **Persoonlijke en project-instructies:**
  - Persoonlijke instructies worden geladen via `paths::agents_file()` in `crates/paths/src/paths.rs` (`%APPDATA%\Zed\AGENTS.md` op Windows; `~/.config/zed/AGENTS.md` op macOS/Linux).
  - Project-instructies staan gedefinieerd als `RULES_FILE_NAMES` in `crates/prompt_store/src/prompts.rs` (`.rules`, `.cursorrules`, `.windsurfrules`, `.clinerules`, `.github/copilot-instructions.md`, `AGENT.md`, `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`), worden geladen in `crates/agent/src/agent.rs` (`RULES_FILE_REL_PATHS`) en in de systeemprompt verwerkt via `crates/agent/src/templates.rs` en `crates/agent/src/templates/system_prompt.hbs`.
  - Documentatie: `docs/src/ai/rules.md` en `docs/src/ai/instructions.md`.

**Betekenis voor de second brain:** `AGENTS.md` is geschikt voor een paar vaste afspraken (bijv. *"check en werk de second brain bij via MCP"*), niet voor groeiend geheugen — en `%APPDATA%\Zed\AGENTS.md` geldt alleen voor Zed Agent, niet automatisch voor externe agents.

### 2.3 Skills

Zed heeft een eigen Skills-systeem volgens het `SKILL.md`-formaat:

- **Implementatie:**
  - `crates/agent_skills/agent_skills.rs` (laden, validatie, prioriteit `ProjectLocal > Global > BuiltIn`, max 100 KB per `SKILL.md` in `MAX_SKILL_FILE_SIZE`, max 50 KB totaal catalogusbudget in `MAX_SKILL_DESCRIPTIONS_SIZE`)
  - `crates/agent_skills/global_skill_paths.rs` (veilige padresolutie voor `~/.agents/skills`)
  - `crates/agent_skills/builtin/create-skill/SKILL.md`
  - `crates/agent/src/tools/skill_tool.rs` (`SkillTool`, progressive disclosure) en `crates/agent/src/global_skills.rs`
  - Documentatie: `docs/src/ai/skills.md`
- **Locaties:** globaal in `~/.agents/skills/<skill-naam>/SKILL.md` en project-lokaal in `<worktree>/.agents/skills/<skill-naam>/SKILL.md` (alleen in trusted worktrees).

**Betekenis voor de second brain:** Skills zijn ideaal om **werkwijzen** vast te leggen (bijv. een skill `second-brain` met vaste regels voor taggen, samenvatten en wat wel/niet opgeslagen mag worden). Ze zijn **niet** geschikt als geheugenopslag zelf: de structuur is bewust plat, de catalogus is begrensd op 50 KB, de agent mag `SKILL.md` niet vrijuit bewerken, en Zed Skills worden niet automatisch door alle externe agents gedeeld.

### 2.4 Journal

Zed heeft een lichte ingebouwde dagboekfunctie:

- **Implementatie:**
  - `crates/journal/src/journal.rs` (actie `journal::NewJournalEntry`, opent of maakt `<journal.path>/journal/YYYY/MM/DD.md` en voegt een tijdstempel-kop `# HH:MM` of `# H:MM AM/PM` in)
  - `crates/settings_content/src/settings_content.rs` (`JournalSettingsContent` met `path` en `hour_format`)

**Betekenis voor de second brain:** het journal schrijft al gewone Markdown-bestanden op een instelbaar pad (`journal.path`, op Windows ook met absolute paden). Het heeft zelf geen zoekindex of MCP-koppeling, maar als de second brain met gewone Markdown-bestanden werkt, kan Zed's Journal direct naar dezelfde map schrijven (bijv. `journal.path` zetten op de hoofdmap van de second brain, zodat Zed automatisch schrijft in `<second-brain>/journal/YYYY/MM/DD.md`).

### 2.5 Lokale modellen via `llama.cpp`

Deze Zed-codebase heeft al een directe **`llama.cpp`-provider**:

- `crates/llama_cpp/src/llama_cpp.rs` (standaard `http://localhost:8080`, ondersteunt single-model en router mode, streaming en tool calling via `tools`/`tool_choice`/`supports_tools`)
- `crates/language_models/src/provider/llama_cpp.rs` (`LlamaCppLanguageModelProvider`)

Daardoor kan een lokaal model in `llama.cpp` direct binnen Zed Agent draaien en **precies dezelfde MCP-tools** gebruiken als Claude, Codex en Antigravity (mits het gekozen GGUF-model tool calling ondersteunt).

---

## 3. Vergelijking van drie aanpakken

Hieronder worden drie realistische architecturen vergeleken die allemaal 100% lokaal op Windows x64 en ARM64 kunnen draaien zonder Docker of WSL.

### Aanpak 1: Map met gewone Markdown-bestanden + kleine lokale MCP-server

- **Opzet:** Alle notities, geheugenitems en journal-bestanden staan als gewone `.md`-bestanden met lichte YAML-frontmatter in één lokale map buiten de Zed-repo (bijv. `%USERPROFILE%\second-brain`). Daarboven draait één kleine, losstaande Rust-binary als lokale `stdio` MCP-server met tools om te lezen, zoeken, lijsten, aanmaken en aanvullen.
- **Clients:** Zed Agent (inclusief `llama.cpp`), Claude (via ACP vanuit Zed of eigen MCP-config), Codex (via ACP of eigen MCP-config) en Antigravity spreken allemaal dezelfde MCP-binary aan. Daarnaast kun je de map altijd direct in Zed (incl. `journal::NewJournalEntry`) openen en bewerken.
- **Zoeken:** Directe bestands-/frontmatter-scan in Rust (snel genoeg voor honderden tot enkele duizenden notities), met later een optionele, altijd opnieuw op te bouwen lokale SQLite FTS5-cache op schijf voor BM25-ranking en sneller full-text zoeken.

### Aanpak 2: Native in de Zed-fork bouwen (Journal + eigen opslag/index + ingebouwde tools)

- **Opzet:** Uitbreiden van Zed zelf (`crates/journal`, `crates/agent`, `crates/agent_ui`, plus opslag/FTS-index via Zed's eigen `sqlez`/SQLite) met ingebouwde agent-tools en UI-panelen voor notities en geheugen.
- **Clients:** Werkt direct voor Zed Agent (en dus `llama.cpp` binnen Zed), maar **niet** automatisch voor standalone Claude, Codex of Antigravity. Om die ook toegang te geven, moet je alsnog een losse MCP-server of bridge bouwen die dezelfde opslag/database leest en veilig concurrentiesituaties (file locks / SQLite WAL) afhandelt.
- **Zoeken:** Goed full-text zoeken binnen Zed via SQLite FTS5 of Zed's eigen `search`/`fuzzy`-crates.

### Aanpak 3: Lokale vector-/embedding-second-brain + MCP-server

- **Opzet:** Een lokale MCP-server die notities indexeert in een lokale vectorstore (bijv. SQLite met vector-extensie of LanceDB) met behulp van een lokaal embeddingmodel (bijv. via een extra `llama.cpp`-embedding-instantie of ONNX Runtime) voor semantisch zoeken naast keyword-search.
- **Clients:** Net als bij Aanpak 1 kunnen Claude, Codex, Antigravity en `llama.cpp` via MCP aansluiten.
- **Zoeken:** Sterk bij vage vragen en synoniemen (*"wat hadden we afgesproken over dat cachingprobleem?"* zonder exacte zoekterm), mits chunking en embedding-kwaliteit goed zijn afgestemd.

### Vergelijkingstabel

| Criterium | Aanpak 1: Markdown-map + kleine MCP-server | Aanpak 2: Native in Zed-fork | Aanpak 3: Lokale vector-DB + embeddings + MCP |
| --- | --- | --- | --- |
| **Geheugengebruik (RAM)** | **Zeer laag (~5–20 MB)** per stdio-proces; geen achtergrond-daemon en geen extra ML-model naast `llama.cpp`. | **Laag binnen Zed (~10–40 MB extra)**, maar vereist dat Zed openstaat of alsnog een tweede serverproces draait voor externe agents. | **Hoog (~300 MB–1,5 GB+ extra)** door het embeddingmodel, vectorindex en indexeringsproces naast `llama.cpp`. |
| **Hoeveel werk** | **Klein:** kleine losstaande Rust-binary met ~5–6 MCP-tools, heldere mapconventie en een korte Skill. | **Groot:** meerdere Zed-crates aanpassen, GPUI-UI bouwen, permissies/protocollen integreren én alsnog een MCP-bridge voor externe clients. | **Middelgroot tot groot:** chunking, her-indexeren bij bestandswijzigingen, modelbeheer voor embeddings en extra native dependencies op Windows ARM64. |
| **Zoeken** | **Goed voor dagelijks werk:** exact, regex/keyword, tags, frontmatter-velden, datum/pad; later optioneel uitbreidbaar met BM25 via SQLite FTS5. Geen semantisch zoeken in v1. | **Goed binnen Zed:** full-text/fuzzy via Zed/SQLite, maar lastiger consistent te delen met externe agents. | **Breedst:** keyword + semantisch zoeken op betekenis, maar gevoeliger voor ruis, slechte chunks en verouderde indexen. |
| **Upstream Zed updates overnemen** | **Moeiteloos (0 merge-conflicten):** geen wijzigingen in Zed's Rust-code nodig; gebruikt bestaande MCP-, ACP-, Journal- en Skills-API's. | **Lastig:** aanpassingen in snel veranderende crates (`agent`, `agent_ui`, `project`, `settings_content`) geven terugkerende merge-/rebase-conflicten. | **Moeiteloos (0 merge-conflicten):** draait eveneens los van Zed via MCP. |
| **Windows x64 & ARM64** | **Uitstekend:** pure Rust-binary compileert rechtstreeks voor x64 en ARM64 zonder C/Python/Docker-gedoe. | **Goed** (volgt Zed's eigen Windows-build), maar lange compileertijden bij elke wijziging. | **Kwetsbaarder op ARM64:** native vector-extensies, ONNX/Python-wheels of extra backends geven op Windows ARM64 vaker build- of runtimeproblemen. |
| **Multi-agent compatibiliteit** | **Uitstekend:** één gedeelde MCP-server voor Zed (`llama.cpp`), Claude, Codex en Antigravity, plus direct leesbaar als gewone bestanden. | **Matig:** primair Zed-gebonden; externe clients blijven tweedehands tenzij je alsnog Aanpak 1 ernaast bouwt. | **Goed:** via MCP deelbaar, maar zwaarder om parallel vanuit meerdere clients op één lokale DB te draaien. |

---

## 4. Aanbeveling

**Kies Aanpak 1: een lokale map met gewone Markdown-bestanden (buiten deze repo) + één kleine, native Rust MCP-server erboven**, aangevuld met een korte gedeelde **Skill** (`second-brain`) en Zed's bestaande **Journal**.

### Waarom dit het beste past

1. **Minimaal geheugen naast `llama.cpp`:** een kleine Rust `stdio` MCP-binary gebruikt enkele megabytes RAM en laat bijna al het geheugen vrij voor het lokale GGUF-model.
2. **Nul fork-schuld richting upstream Zed:** Zed ondersteunt al `context_servers` (`stdio`), ACP-doorsturing naar externe agents, `llama.cpp` als LLM-provider, Skills en `journal`. Je hoeft geen enkele kern-crate van Zed te patchen, waardoor upstream updates probleemloos blijven.
3. **Eén waarheid voor alle vier de clients:**
   - **Zed Agent + `llama.cpp`** gebruikt de MCP-server direct via `context_servers` in Zed's gebruikersinstellingen.
   - **Claude** en **Codex** kunnen dezelfde server zowel via Zed's ACP-forwarding als standalone via hun eigen MCP-configuratie aanroepen.
   - **Antigravity** sluit aan via zijn eigen lokale MCP-serverconfiguratie met precies hetzelfde binary-pad en dezelfde root-map.
4. **Geen lock-in en makkelijk te inspecteren:** omdat alles gewone Markdown is, kun je notities altijd handmatig in Zed lezen, bewerken, doorzoeken of lokaal back-uppen (eventueel met een eigen privé-Git-repo buiten deze Zed-repo).
5. **Veilige groeipad-optie:** mocht de verzameling later groeien naar duizenden notities, dan kun je **binnen dezelfde MCP-server** een lokale, weggooibare SQLite FTS5-cache (of later zelfs optionele embeddings) toevoegen, zonder het bestandsformaat of Zed zelf aan te passen.

### Veiligheid & privacy-hygiëne (geen gegevens in de repo)

- Bewaar de second brain **altijd buiten deze Zed-repo**, bijvoorbeeld op `%USERPROFILE%\second-brain` (of een eigen schijfmap), doorgegeven via een omgevingsvariabele (`SECOND_BRAIN_DIR`) of CLI-argument (`--root`) in de lokale gebruikersconfiguratie (`%APPDATA%\Zed\settings.json` en de lokale configs van Claude/Codex/Antigravity).
- De MCP-server canonicaliseert elk pad en weigert alles buiten de geconfigureerde root-map (bescherming tegen path traversal en symlinks buiten de root).
- Sla **nooit** API-keys, wachtwoorden, tokens of herstelcodes op in notities of geheugenitems; neem dat ook expliciet op in de Skill/instructie en optioneel als simpele waarschuwing/filter bij het schrijven.
- Gebruik Zed's fijnmazige MCP-permissies (`mcp:second-brain:<tool>`): bijvoorbeeld lees- en zoektools automatisch toestaan (`"allow"`), en destructieve of overschrijvende acties op `"confirm"` zetten.

---

## 5. Kleine eerste versie (MVP) in stappen

Het doel van v1 is om binnen korte tijd een werkende, zuinige basis te hebben zonder over-engineering.

### Stap 1 — Mapstructuur en bestandsformaat vastleggen (buiten de repo)

Maak lokaal één root-map aan (bijv. `%USERPROFILE%\second-brain`) met een simpele, vaste indeling:

```text
<second-brain>/
├── memory/        # Korte, duurzame feiten, voorkeuren en vaste afspraken (per onderwerp)
├── notes/         # Projectnotities, architectuurkeuzes, samenvattingen, naslag
├── journal/       # Dagnotities: YYYY/MM/DD.md (sluit 1-op-1 aan op Zed's Journal)
└── inbox/         # Snelle ruwe aantekeningen om later op te schonen
```

Gebruik lichte YAML-frontmatter voor gewone notities (`notes/` en `memory/`):

```markdown
---
title: Korte duidelijke titel
tags: [zed, lokaal]
updated: 2026-12-27
source: claude
---

Korte inhoud in gewone Markdown...
```

Stel in je eigen lokale Zed-instellingen (`%APPDATA%\Zed\settings.json`) `journal.path` in op `<second-brain>` (Zed voegt zelf `/journal/YYYY/MM/DD.md` toe via `crates/journal/src/journal.rs`).

### Stap 2 — Kleine lokale Rust MCP-server bouwen (aparte kleine repo/map)

Bouw een compacte, losstaande Rust CLI-binary (`second-brain-mcp`) met `stdio`-transport (JSON-RPC MCP) en zonder achtergrond-daemon. Houd het aantal tools bewust klein en duidelijk zodat ook kleinere lokale `llama.cpp`-modellen ze betrouwbaar aanroepen:

1. `search_notes(query, folder?, tag?, limit?)` — doorzoekt titels, tags en inhoud (case-insensitive substring + optionele woordmatch) en geeft korte snippets + relatieve paden terug.
2. `list_notes(folder?, tag?, limit?)` — geeft een compact overzicht van recente of getagde bestanden (relatief pad, titel, tags, wijzigingsdatum).
3. `read_note(path, max_chars?)` — leest één notitie binnen de root-map (met limiet om het contextvenster van lokale modellen te sparen).
4. `write_note(path, title, tags?, content, overwrite?)` — maakt een nieuwe notitie aan of werkt een bestaande notitie bij (atomische write via temp-file + rename om corruptie bij gelijktijdige clients te voorkomen).
5. `append_note(path, content, heading?)` — voegt veilig een blok toe aan een bestaande notitie, geheugenbestand of het dagjournal van vandaag (handig voor snel aanvullen zonder het hele bestand te hoeven herschrijven).

Technische uitgangspunten voor v1:
- **Alleen MCP Tools** (geen afhankelijkheid van MCP Resources, zodat Zed direct alles ondersteunt).
- **Kleine responses:** beperk standaard het aantal zoekresultaten (bijv. 10) en de snippet-lengte, zodat kleinere `llama.cpp`-modellen hun context niet voltrekken.
- **Geen zware C/Python-dependencies:** puur Rust (`serde`, `serde_json`, simpele frontmatter-parser en directory-walk), zodat cross-/native builds op Windows x64 én ARM64 direct werken.

### Stap 3 — Bouwen en verifiëren op Windows x64 en ARM64

- Compileer release-binaries voor `x86_64-pc-windows-msvc` en `aarch64-pc-windows-msvc`.
- Verifieer met een kleine rooktest over `stdin`/`stdout`: `initialize` → `tools/list` → `write_note` → `search_notes` → `read_note` → `append_note`, plus een test dat paden buiten de root (`..\...`) netjes geweigerd worden.
- Meet geheugengebruik en zoektijd op een set van bijv. 500–1.000 testnotities.

### Stap 4 — Aansluiten op alle vier de clients

- **Zed (Zed Agent + `llama.cpp` + ACP-agents):** voeg de binary lokaal toe onder `context_servers` in `%APPDATA%\Zed\settings.json`:

```json
{
  "context_servers": {
    "second-brain": {
      "command": "<pad-naar>/second-brain-mcp.exe",
      "args": ["--root", "<pad-naar-second-brain>"]
    }
  }
}
```

- **Zed + `llama.cpp`:** verbind Zed's ingebouwde `llama.cpp`-provider met de lokale server (`http://localhost:8080`) met een model dat tool calling ondersteunt, en test één zoek- en één aanvuloefening.
- **Claude & Codex:** gebruik ze vanuit Zed via ACP (Zed stuurt `context_servers` automatisch door) én/of neem dezelfde binary + `--root` op in hun eigen lokale MCP-configuratie voor terminalgebruik buiten Zed.
- **Antigravity:** registreer dezelfde lokale `stdio` MCP-server in de lokale MCP-configuratie van Antigravity.

### Stap 5 — Gedeelde gedragsafspraak (Skill + korte instructie)

Voeg lokaal één korte skill toe (bijv. `~/.agents/skills/second-brain/SKILL.md`, niet in deze repo) met duidelijke spelregels voor alle agents:
- Zoek eerst kort in `memory/` en `notes/` voordat je een nieuw bestand aanmaakt (voorkom duplicaten).
- Houd geheugenitems kort, feitelijk en gedateerd; dump geen hele chatlogs.
- Schrijf nooit API-sleutels, wachtwoorden, tokens of gevoelige privégegevens weg.
- Gebruik `append_note` voor dagelijkse aantekeningen in `journal/YYYY/MM/DD.md` of lopende logs.

### Stap 6 — Pas uitbreiden wanneer het echt nodig is (v2+)

Zodra v1 in de praktijk goed werkt en het aantal notities groeit (bijv. > 2.000 bestanden of behoefte aan betere ranking):
- Voeg een **lokale, volledig heropbouwbare SQLite FTS5-index** (bijv. in `<second-brain>/.cache/index.sqlite`, buiten eventuele Git-sync) toe binnen `second-brain-mcp` voor snelle BM25-zoekresultaten.
- De Markdown-bestanden blijven altijd de enige bron van waarheid; de cache mag op elk moment verwijderd en opnieuw opgebouwd worden.
- Overweeg semantisch zoeken pas veel later als optionele uitbreiding wanneer keyword/tag/FTS5 aantoonbaar tekortschiet en er genoeg RAM-ruimte naast `llama.cpp` is.
