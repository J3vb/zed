# Settings-audit: geheimen en per-machine-waarden in Zed-instellingen

Datum: 2026-12-27. Alleen gebaseerd op code die in deze repo is gelezen:
`crates/settings_content` (instellingsdefinities), `crates/settings` (laden/opslaan)
en `assets/settings/default.json` (verificatie van de JSON-paden). Geen gebruikers-
`settings.json` geopend.

Opmerking over JSON-paden: `SettingsContent.project` en `.remote` staan op
`#[serde(flatten)]` (`crates/settings_content/src/settings_content.rs` L340-356),
daarom staan velden als `context_servers`, `ssh_connections`, `lsp`, `dap` en
`terminal` topLevel in `settings.json`, ook al zitten ze in de code in
`ProjectSettingsContent` resp. `RemoteSettingsContent`.

In `crates/settings` zelf zijn geen instellingsvelden gedefinieerd: `settings.rs`
re-exporteert `Settings`/`SettingsStore` uit `settings_store`
(`crates/settings/src/settings.rs` L46-50). Geen geheim- of padvelden gevonden in
deze crate.

## Geheimen (kunnen API-sleutels, tokens, headers of omgevingsvariabelen bevatten)

| Instelling (JSON-pad) | Bestand en regel | Geheim of per pc | Waarom |
| --- | --- | --- | --- |
| `language_models.<provider>.custom_headers` | `crates/settings_content/src/language_model.rs` L38 (Anthropic), L46 (Anthropic-compatible), L124 (Bedrock), L218 (Ollama), L267 (OpenCode), L319 (LM Studio), L342 (llama.cpp), L367 (DeepSeek), L384 (Mistral), L405 (OpenAI), L434 (OpenAI-compatible), L502 (Vercel AI Gateway), L522 (Google), L539 (xAI), L603 (OpenRouter) | Geheim | Vrije `HashMap<String, String>` met HTTP-headers die bij elke API-request worden meegestuurd; typische plek voor `Authorization`-tokens. |
| `language_models.lmstudio.api_key` | `crates/settings_content/src/language_model.rs` L317 | Geheim | Expliciet API-sleutelveld; het enige `api_key`-veld dat in `settings_content` is gevonden. |
| `context_servers.<naam>.headers` (HTTP-variant) | `crates/settings_content/src/project.rs` L531 | Geheim | Headers die naar een remote (M)CP-server worden gestuurd; daar horen auth-tokens. |
| `context_servers.<naam>.oauth.client_id` / `.oauth.client_secret` | `crates/settings_content/src/project.rs` L586 / L591 (`OAuthClientSettings`) | Geheim | OAuth-clientreferenties. De comment bij `client_secret` (L587-589) zegt dat een secret bij voorkeur interactief via de keychain wordt ingevoerd, maar het veld bestaat in settings. |
| `context_servers.<naam>.env` (stdio-variant, via `ContextServerCommand`) | `crates/settings_content/src/project.rs` L601 | Geheim | Willekeurige omgevingsvariabelen voor het MCP-serverproces; vaak API-sleutels. Bewijs dat de code dit als gevoelig ziet: de `Debug`-impl (L606-628) redactewaarden waarbij `util::redact::should_redact(k)` true is. |
| `agent_servers.<naam>.env` | `crates/settings_content/src/agent.rs` L872 (custom-variant) en L901 (registry-variant) | Geheim | Omgevingsvariabelen die aan een ACP-agentproces worden doorgegeven; kunnen API-sleutels bevatten. |
| `lsp.<language_server>.binary.env` | `crates/settings_content/src/project.rs` L315 (`BinarySettings.env`, gebruikt via `LspSettings.binary` L275) | Geheim | Omgevingsvariabelen voor het language-server-binary. |
| `dap.<naam>.env` | `crates/settings_content/src/project.rs` L483 (`DapSettingsContent.env`, gebruikt via `ProjectSettingsContent.dap` L66) | Geheim | Omgevingsvariabelen voor een debug adapter. |
| `terminal.env` | `crates/settings_content/src/terminal.rs` L24 (`ProjectTerminalSettingsContent.env`) | Geheim | Omgevingsvariabelen in de geïntegreerde terminal; gebruikers zetten hier al snel tokens in. |
| `dev_container_connections.<naam>.remote_env` | `crates/settings_content/src/settings_content.rs` L1618 (`DevContainerConnection.remote_env: BTreeMap<String, String>`) | Geheim | Omgevingsvariabelen die in de dev container worden gezet. |

## Per pc (paden, adressen en machine-afhankelijke waarden)

| Instelling (JSON-pad) | Bestand en regel | Geheim of per pc | Waarom |
| --- | --- | --- | --- |
| `proxy` | `crates/settings_content/src/settings_content.rs` L452; `assets/settings/default.json` L3005 | Per pc | Proxy-URL hoort bij het netwerk van de machine. Zie ook twijfelgevallen (kan referenties bevatten). |
| `server_url` | `crates/settings_content/src/settings_content.rs` L461; `default.json` L2943 | Per pc | Welke Zed-server wordt benaderd; verschilt per installatie/omgeving. |
| `credentials_url` | `crates/settings_content/src/settings_content.rs` L468 | Per pc | URL die als keychain-sleutel dient om meerdere Zed-instanties naast elkaar te kunnen draaien. |
| `node.path`, `node.npm_path` | `crates/settings_content/src/project.rs` L1046, L1048 (`NodeBinarySettings`); `default.json` L2409-2410 | Per pc | Bestandssysteem-paden naar node/npm. |
| `journal.path` | `crates/settings_content/src/settings_content.rs` L1384 (`JournalSettingsContent.path`); `default.json` L2073 | Per pc | Map waar journal-items worden opgeslagen. |
| `ssh_connections[].host` / `.username` / `.port` / `.args` / `.projects` / `.port_forwards` | `crates/settings_content/src/settings_content.rs` L1624-1639 (`SshConnection`); `default.json` L3029 | Per pc | Hostname, gebruikersnaam, poort, SSH-args en projectpaden per machine/gebruiker. |
| `wsl_connections[].distro_name` / `.user` / `.projects` | `crates/settings_content/src/settings_content.rs` L1647-1650 (`WslConnection`) | Per pc | WSL-distributie, gebruiker en paden; alleen relevant op Windows. |
| `dev_container_connections[].name` / `.remote_user` / `.container_id` | `crates/settings_content/src/settings_content.rs` L1613-1615 (`DevContainerConnection`) | Per pc | Containernaam, gebruiker en container-ID per machine. |
| `lsp.<language_server>.binary.path` / `.arguments` | `crates/settings_content/src/project.rs` L313-314 (`BinarySettings`) | Per pc | Pad naar en argumenten voor het language-server-binary. |
| `dap.<naam>.binary` / `.args` | `crates/settings_content/src/project.rs` L481-482 (`DapSettingsContent`) | Per pc | Pad naar en argumenten voor de debug adapter. |
| `context_servers.<naam>.command` / `.args` (stdio-variant) | `crates/settings_content/src/project.rs` L598, L600 (`ContextServerCommand`) | Per pc | Pad naar het MCP-server-programma en argumenten. |
| `agent_servers.<naam>.command` / `.args` (custom-variant) | `crates/settings_content/src/agent.rs` L867, L869 (`CustomAgentServerSettings::Custom`) | Per pc | Pad naar het agent-programma en argumenten. |
| `agent.sandbox_permissions.write_paths` | `crates/settings_content/src/agent.rs` L1054 (items zijn `GrantedWritePathContent` met `requested`/`resolved`, L932-938) | Per pc | Absolute bestandssysteem-paden die als schrijfbaar zijn toegestaan; afhangen van de machine. |
| `language_models.<provider>.api_url` | `crates/settings_content/src/language_model.rs` L36, L44, L214, L265, L316, L335, L365, L382, L403, L432, L500, L520, L537, L601; Bedrock: `endpoint_url` L128 | Per pc | Server-URL's, vaak localhost of een self-hosted endpoint. |
| OpenCode-model: `custom_model_api_url` | `crates/settings_content/src/language_model.rs` L305 (`OpenCodeAvailableModel`) | Per pc | Aangepaste API-URL per model. |
| `edit_predictions.copilot.proxy` / `.proxy_no_verify` | `crates/settings_content/src/language.rs` L249, L253; `default.json` L2033-2034 | Per pc | Copilot-gerichte proxy; `proxy_no_verify` verzwakt TLS (zie twijfelgevallen). |
| `edit_predictions.codestral.api_url` | `crates/settings_content/src/language.rs` L279 | Per pc | Base-URL van een Codestral FIM-server. |
| `edit_predictions.ollama.api_url` | `crates/settings_content/src/language.rs` L336 | Per pc | Default `http://localhost:11434`; lokaal endpoint. |
| `edit_predictions.open_ai_compatible_api.api_url` | `crates/settings_content/src/language.rs` L183 | Per pc | URL van een eigen OpenAI-compatibele server. |

## Twijfelgevallen (beslissing nodig)

- `proxy` (`settings_content.rs` L452): een proxy-URL mag referenties bevatten
  (`http://user:pass@host`). Meestal als "per pc" classificeerbaar, maar kan
  geheim zijn.
- `credentials_url` (`settings_content.rs` L468): zelf geen secret, maar bepaalt
  onder welke keychain-sleutel referenties worden opgeslagen en onthult welke
  account/instantie wordt gebruikt.
- `ssh_connections[].args` (`settings_content.rs` L1628): vrije SSH-argumenten;
  kunnen bijvoorbeeld een key-pad (`-i /pad/naar/sleutel`) bevatten.
- `language_models.<provider>.available_models[].extra_beta_headers`
  (`language_model.rs` L64, L108, L585): vrije headervalues; meestal feature-flags
  en geen secrets, maar het formaat staat geen restricties toe.
- `context_servers.<naam>.settings` (extension-variant, `project.rs` L555):
  willekeurige JSON die naar de extension gaat; kan extensie-afhankelijk geheimen
  bevatten.
- `language_models.bedrock.authentication_method` (`language_model.rs` L131) en
  `.profile` (L130): selecteren de auth-methode (enum met o.a. een `api_key`-variant,
  L199-209) en een AWS-profielnaam. De sleutel zelf staat niet in dit veld, maar
  de profielnaam onthelt accountstructuur.
- `api_url`/`server_url` in het algemeen: als een URL een sleutel als query-parameter
  bevat, wordt het een geheim; in de code is daar niets voor vorgesehen.
- `edit_predictions.copilot.proxy_no_verify` (`language.rs` L253): geen geheim en
  geen pad, maar wel een beveiligingsgevoelige schakelaar (TLS-verificatie uit).

## Geverifieerd zonder treffers

- `telemetry` (`settings_content.rs` L780-794: `diagnostics`, `metrics`,
  `anthropic_retention`) en `session` (`project.rs` L490-500): geen geheim- of
  padvelden gevonden.
- `crates/settings_content/src/extension.rs`: geen treffers voor
  `env`/`url`/`secret`/`token`/`headers`.
- `worktree.private_files` (`project.rs` L212): geen container van geheimen, maar
  regelt welke bestands-patroontjes (`.env`, `*.pem`, `*.key`, ...) Zed als
  privacygevoelig treats.