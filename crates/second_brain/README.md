# `second_brain` — Core Crate

De UI-vrije kern voor Zed's lokale Second Brain. Het scherm (UI-panel) wordt apart gebouwd en praat rechtstreeks tegen de publieke API van deze crate.

## Mapstructuur

```text
<root_dir>/
├── _meta/
│   └── projects.yaml            # Optioneel: projectnamen, git-remotes en aliassen
└── notes/                       # Alle notities leven strikt binnen deze map
    ├── shared/                  # Gedeelde map over alle projecten heen
    │   ├── memory/
    │   ├── notes/
    │   ├── journal/             # YYYY/MM/DD.md
    │   └── inbox/
    └── projects/
        └── <project-slug>/
            ├── project.md
            ├── memory/
            ├── notes/
            └── journal/
```

- Alle notitiepaden worden strikt binnen `<root_dir>/notes/` gevalideerd (`shared/...` of `projects/<slug>/...` met `.md`-extensie). Paden met `..`, absolute paden, verborgen bestanden of symlinks buiten `notes/` worden geweigerd (`SecondBrainError::PathOutsideNotesDir` / `SecondBrainError::InvalidPath`).
- De SQLite FTS5-index (via Zed's `sqlez` / gebundelde `libsqlite3-sys`) staat standaard in de lokale OS-cachemap buiten `<root_dir>` (`default_index_path`), zodat de index per pc blijft, nooit in Git terechtkomt en altijd opnieuw opgebouwd kan worden.

---

## Functies die het scherm kan gebruiken

Alle hoofdmethoden hangen aan [`SecondBrain`](src/second_brain.rs) (veilig te delen via `Arc<SecondBrain>` tussen het UI-panel en de lokale MCP-server).

### 1. Opstarten & configuratie

| Functie / Type | Doel voor het scherm |
| --- | --- |
| `SecondBrainConfig::new(root_dir)` | Maakt configuratie aan met standaard per-pc indexpad buiten Git. |
| `.with_index_path(path)` | Optioneel eigen lokaal pad voor de SQLite FTS5-cache opgeven. |
| `.with_local_override(workspace_dir, slug)` | Machine-lokale projectkoppeling toevoegen voor mappen zonder git-remote. |
| `SecondBrain::open(config) -> Result<SecondBrain, SecondBrainError>` | Initialiseert `notes/`, opent of herstelt de FTS5-index en synchroniseert incrementeel met schijf. |
| `brain.root_dir()` / `brain.notes_dir()` / `brain.index_path()` | Leest de actieve root-, notities- en indexpaden uit. |
| `brain.set_active_workspace(Option<PathBuf>)` | Geeft de huidige werkmap uit Zed door zodat de in-process MCP-server automatisch het actieve project herkent wanneer een agent geen `cwd` meestuurt. |
| `brain.set_local_project_override(workspace_dir, slug)` | Voegt runtime een lokale werkmap-koppeling toe. |

### 2. Projectwisselaar & projectherkenning

| Functie | Doel voor het scherm |
| --- | --- |
| `brain.list_projects() -> Result<Vec<ProjectInfo>, _>` | Vult de projectwisselaar (`slug`, `name`, korte `summary` uit `project.md`, `remotes`, `aliases`, `note_count`). |
| `brain.resolve_project(workspace_dir) -> Result<ProjectResolution, _>` | Herkent het project voor de huidige Zed-workspace via `git remote` (inclusief git worktrees), lokale override of `.second-brain.json`. |
| `brain.ensure_project(slug, name) -> Result<ProjectInfo, _>` | Maakt de submappen (`memory/`, `notes/`, `journal/`) en een start-`project.md` aan voor een nieuw project. |

### 3. Zoekbalk & notitielijst (SQLite FTS5)

| Functie | Doel voor het scherm |
| --- | --- |
| `brain.search_notes(SearchNotesQuery) -> Result<Vec<SearchHit>, _>` | Snelle FTS5-zoekactie met BM25-ranking, snippets, `ProjectScope` (`Current`, `Shared`, `Project(slug)`, `All`), `tag`-filter, `folder`-filter en boost voor het actieve project. |
| `brain.list_notes(ListNotesQuery) -> Result<Vec<NoteSummary>, _>` | Haalt de notitielijst op (gesorteerd op actief project en `updated DESC`) voor het linkerpanel. |
| `ProjectScope::parse(&str)` | Parset `"current"`, `"shared"`, `"all"` of `"project:<slug>"`. |

### 4. Notities openen, bewerken, aanmaken & dagboek

| Functie | Doel voor het scherm |
| --- | --- |
| `brain.read_note(relative_path, max_chars) -> Result<NoteDocument, _>` | Leest notitie met frontmatter, `title`, `tags`, `updated`, `updated_by`, `revision` (SHA-256) en inhoud. |
| `brain.create_note(CreateNoteRequest) -> Result<CreateNoteResult, _>` | Maakt een nieuwe notitie aan met een unieke bestandsnaam afgeleid van de titel (`<slug>.md`, `<slug>-2.md`, ...), inclusief secret-controle, per-pad lock en directe FTS5-indexering. |
| `brain.move_note(MoveNoteRequest) -> Result<MoveNoteResult, _>` | Verplaatst een notitie naar een ander project (of naar `shared/`) met deadlock-vrije locks, botsingsvrije doelnaam (overschrijft nooit een bestaand bestand), bijgewerkte `project`-frontmatter en directe FTS5-indexupdate. |
| `slugify_title(&str) -> String` | Hulpfunctie die een titel omzet naar een veilige bestandsnaam-slug (voor live preview in een dialoog). |
| `brain.write_note(WriteNoteRequest) -> Result<WriteNoteResult, _>` | Schrijft atomisch met per-pad lock, secret-controle en optimistic concurrency (`expected_revision`). Zonder `expected_revision` op een bestaand bestand wordt een `.conflict-*.md` bewaarkopie gemaakt zodat nooit tekst verloren gaat. |
| `brain.append_note(AppendNoteRequest) -> Result<AppendNoteResult, _>` | Voegt lock-veilig tekst toe (optioneel onder een `heading`) met secret-controle; gelijktijdige schrijfacties verliezen nooit tekst. |
| `brain.resolve_absolute_path(relative_path) -> Result<PathBuf, _>` | Vertaalt een veilig relatief notitiepad naar het absolute bestandspad om het gewone `.md`-bestand rechtstreeks in Zed's editor te openen bij een klik. |
| `brain.today_journal_path(Option<&str>) -> Result<String, _>` | Geeft het relatieve pad voor vandaag (`shared/journal/YYYY/MM/DD.md` of `projects/<slug>/journal/YYYY/MM/DD.md`) voor de knop "Vandaag in journal". |

### 5. Conflict-badge & live bijwerken

| Functie | Doel voor het scherm |
| --- | --- |
| `brain.list_conflicts() -> Result<Vec<ConflictNote>, _>` | Haalt alle `.conflict-*.md` bestanden op (met `conflict_of`) zodat het scherm een conflict-badge en diff-actie kan tonen. |
| `brain.start_watcher(Option<ChangeCallback>) -> Result<NoteWatcher, _>` | Start een lichte achtergrond-watcher op `notes/` die de FTS5-index vanzelf bijwerkt bij externe wijzigingen en via `WatchChange` (`Updated`, `Removed`, `Rescanned`) het scherm kan laten verversen. Bewaar de `NoteWatcher` zolang het panel leeft. |
| `brain.sync_index() -> Result<IndexStats, _>` | Incrementele synchronisatie op basis van bestandstijd en -grootte. |
| `brain.rebuild_index() -> Result<IndexStats, _>` | Bouwt de volledige SQLite FTS5-index opnieuw op vanuit `notes/`. |
| `brain.index_stats() -> Result<IndexStats, _>` | Geeft aantal geïndexeerde notities, indexpad en schijfgrootte terug. |

### 6. Secret-controle (ook los aan te roepen vanuit UI)

| Functie | Doel voor het scherm |
| --- | --- |
| `scan_text(text, ScanOptions)` | Controleert tekst op bekende API-keys, private keys, verbindingsstrings met wachtwoord, JWT/Bearer-tokens, verdachte key-value regels en hoge entropie. `SecretFinding` bevat **nooit** het gevonden geheim. |
| `scan_filename(relative_path)` | Controleert op verboden bestandsnamen (`.env*`, `*.key`, `*.pem`, `*credentials*.json`, enz.). |

### 7. Lokale MCP-server starten vanuit Zed

| Functie / Type | Doel voor het scherm / Zed-init |
| --- | --- |
| `default_token_path()` | Standaard lokaal pad voor het bearer-token buiten elke Git-repo. |
| `AuthToken::load_or_create(path)` / `AuthToken::generate()` | Laadt of genereert een 256-bit lokaal bearer-token (ge-zeroized bij drop, altijd `[REDACTED]` in logs). |
| `McpServerConfig::loopback(port, token)` | Configureert de MCP-server op `127.0.0.1:<port>` (poort `0` kiest automatisch een vrije poort). |
| `start_mcp_server(Arc<SecondBrain>, config) -> Result<McpHttpServer, _>` | Start de loopback-only Streamable HTTP MCP-server op `http://127.0.0.1:<port>/mcp`. |
| `server.endpoint_url()` / `server.port()` / `server.shutdown()` | Leest het lokale endpoint voor registratie/configuratie uit en sluit netjes af. |
| `McpHandler::new(Arc<SecondBrain>)` | Pure JSON-RPC 2.0 MCP-dispatcher zonder HTTP-laag (handig voor directe tests of latere transports). |

### 8. Git-synchronisatie & status voor het scherm

Alle Git-opdrachten lopen serieel (altijd één `git`-opdracht tegelijk) via [`GitSyncCoordinator`](src/sync.rs), gebruiken de bestaande Git-aanmelding op de pc zonder tokens op te slaan of te loggen, synchroniseren uitsluitend `notes/`, `_meta/` en de gedeelde Zed-instellingen in `settings/pcs/` (laten de rest van `settings/` ongemoeid), scannen elk gewijzigd bestand vóór commit op geheimen (waarbij alleen verdachte notities worden tegengehouden) en bewaren bij conflicten beide versies zonder merge-tekens.

| Functie / Type | Doel voor het scherm |
| --- | --- |
| `GitSyncConfig::default()` | Standaardinstellingen: ophalen bij start (`initial_fetch: true`), elke 3 minuten periodiek ophalen, debounced committen (5s) en pushen (10s) na elke wijziging. |
| `start_git_sync(Arc<SecondBrain>, GitSyncConfig, Option<SyncStatusCallback>) -> Result<GitSyncCoordinator, _>` | Start de seriële achtergrond-sync en koppelt schrijfacties van `SecondBrain` automatisch aan debounced commit+push. |
| `sync.status() -> SyncStatus` | Actuele momentopname van de status voor de UI (`state`, `last_synced_at`, `pending_changes`, `conflict_files`, `blocked_notes`, `last_error`). |
| `SyncState` | Exacte status voor de UI-badge: `UpToDate` (bijgewerkt), `Syncing` (bezig), `Offline { pending_changes }`, `Conflict { conflict_files }`, of `BlockedSecret { blocked_notes }`. |
| `sync.sync_now() -> Result<SyncStatus, _>` | Knop **"Nu synchroniseren"**: voert direct een volledige geserialiseerde sync-cyclus uit en geeft de nieuwe `SyncStatus` terug. |
| `sync.notify_local_change()` | Optioneel aanroepen vanuit `NoteWatcher` als bestanden buiten `SecondBrain` om (bijv. in een editor) zijn gewijzigd. |
| `sync.shutdown()` | Stopt de sync-thread netjes bij afsluiten. |

### Beschikbare MCP-tools

De server biedt exact de 6 tools uit het ontwerp aan (bereikbaar op `POST http://127.0.0.1:<port>/mcp` met header `Authorization: Bearer <token>` en loopback `Origin`-controle):

1. `list_projects`
2. `search_notes`
3. `list_notes`
4. `read_note`
5. `write_note`
6. `append_note`

### Kort gebruiksvoorbeeld voor het scherm

```rust
use second_brain::{
    AuthToken, ListNotesQuery, McpServerConfig, ProjectScope, SecondBrain, SecondBrainConfig,
    WatchChange, default_token_path, start_mcp_server,
};
use std::path::PathBuf;
use std::sync::Arc;

let config = SecondBrainConfig::new(PathBuf::from(r"C:\pad\naar\second-brain"));
let brain = Arc::new(SecondBrain::open(config)?);

let _watcher = brain.start_watcher(Some(Arc::new(|change: WatchChange| {
    // Trigger UI refresh bij Updated / Removed / Rescanned
    let _ = change;
})))?;

let token = AuthToken::load_or_create(&default_token_path())?;
let mcp_server = start_mcp_server(brain.clone(), McpServerConfig::loopback(0, token))?;
let _endpoint = mcp_server.endpoint_url();

let _projects = brain.list_projects()?;
let _notes = brain.list_notes(ListNotesQuery {
    scope: Some(ProjectScope::Current),
    ..Default::default()
})?;
```

---

## Gemeten prestaties (1.000 verzonnen testnotities)

Gemeten op Windows x64 met `benchmark_1000_notes_memory_and_search_latency` (1.000 synthetische Markdown-notities met YAML-frontmatter over 10 fictieve projecten + `shared/`, ~900 bytes per notitie, 100 FTS5-zoekopdrachten):

| Metriek | Release build (`--release`) | Debug build |
| --- | --- | --- |
| Volledige indexopbouw (1.000 notities) | **144,30 ms** | 258,75 ms |
| Incrementele no-op sync (1.000 notities) | **5,72 ms** | 12,43 ms |
| SQLite FTS5-index op schijf | **1,67 MiB** (1.748.992 bytes) | 1,67 MiB |
| Proces-RSS voor → na index + 100 queries | **8,35 MiB → 13,18 MiB (+4,84 MiB)** | 21,19 MiB → 25,18 MiB (+4,00 MiB) |
| Zoektijd (min / p50 / gem. / p95 / max) | **0,105 / 0,213 / 0,294 / 0,973 / 1,015 ms** | 0,201 / 0,423 / 0,567 / 1,844 / 1,899 ms |

Reproduceren:

```powershell
cargo test -p second_brain --release --test integration benchmark_1000_notes_memory_and_search_latency -- --nocapture
```
