# Zed Personal op laptop en desktop

Deze eerste Windows-proef gebruikt de ingebouwde agent. De laptop beheert de geopende projecten, het model, de opdrachten en de gedeelde notities. Een toegelaten desktop werkt via **Projects**. Zodra de desktop wegvalt, blijft de laptop eigenaar van aangenomen werk. Laat Zed Personal daar open.

De code staat in de aparte werkboom `personal-network`, gebaseerd op `J3vb/zed` op `dev` bij `b354e857ff03`. De proeven gebruikten één Windows-computer, lokale testverbindingen, een testmodel en tijdelijke gegevens. Voor de fysieke proef zijn twee computers nodig.

## Gecontroleerd pakket

De lokale x64-proefversie is gebouwd als Zed Personal 1.36.0 met de wijzigingen in deze werkboom. Het versienummer vermeldt de commit van de build. De twee Zed-programma’s in de ZIP zijn niet digitaal ondertekend.

De ZIP is uitgepakt in een lege map met spaties en een speciaal teken. De twee programma’s gaven hun helptekst terug. De opdrachtregel vond `ZedPersonal.exe` en de toepassing meldde de acties voor Projects en Settings. De vier bestanden uit de ZIP zijn vergeleken met de build en de meegeleverde controlesom is gecontroleerd. De grafische bediening is met GPUI-tests getest. De daadwerkelijke vensters op twee apparaten moeten nog worden gecontroleerd.

## Eerst veilig uitproberen

1. Gebruik voor de proef twee Windows x64-testaccounts en lege testmappen. Pak `Zed-Personal-portable-x64.zip` op elk apparaat in een eigen map uit. De ZIP staat na het bouwen in `target/personal-windows/x64`. Controleer voor het uitpakken de SHA-256 in dezelfde map als de ZIP.

```powershell
$expected = (Get-Content -LiteralPath .\SHA256SUMS.txt -First 1).Split(' ')[0]
$actual = (Get-FileHash -LiteralPath .\Zed-Personal-portable-x64.zip -Algorithm SHA256).Hash
if ($actual -ne $expected) { throw 'De controlesom wijkt af. Gebruik deze kopie niet.' }
```

2. Start vanuit de uitgepakte map rechtstreeks het onderstaande programma. Het aparte profiel scheidt de instellingen, netwerkadministratie en netwerkgeheimen. Een Windows-testaccount scheidt ook de bestaande modelomgeving en andere gebruikersgegevens. Bewaar de mapnaam om bij de volgende proef hetzelfde profiel te openen.

```powershell
$profilePath = Join-Path $env:LOCALAPPDATA 'ZedPersonal-Network-Proef'
& .\ZedPersonal.exe --user-data-dir $profilePath
```

3. Maak op de laptop een lege projectmap met één gewoon tekstbestand. Open de map en vertrouw uitsluitend dit testproject. Stel in **Local Agents → Server** een door Zed beheerde, lokaal bereikbare llama.cpp-server in. Kies lokale modellen voor de ingebouwde agent en de samenvattingen. Schakel **Allow other PCs** uit. Wijzig bij deze proef geen bestaande gedeelde modelsleutel.
4. Kies op de laptop **Settings → Network → Server & Client → Server**. Selecteer de testmap met **Share**. De toegang begint met lezen. Schakel **Agent** alleen voor dit testproject in. **Edit files**, **Terminal** en **Shared notes** zijn afzonderlijke rechten. Agentgereedschap en goedgekeurde terminalopdrachten kunnen de rechten van het Windows-account gebruiken.
5. Kies onder **Backups** een bestaande, lege map buiten het project. Klik op **Save folders and back up now**. Bewaar de herstelcode apart. Wie een tweede testbestemming wil gebruiken, kiest een andere bestaande map.
6. Vul bij **Connection** het privé-IPv4-adres van de laptop met een vrije, vaste poort in, bijvoorbeeld `192.168.1.5:7443`. Kies een eigen testwachtwoord en klik op **Start server**. Gebruik op beide apparaten hetzelfde privénetwerk. Er is geen automatische apparaatdetectie.
7. Kies op de desktop **Client**. Vul hetzelfde adres en de volledige vingerafdruk van de laptop in. Controleer de vingerafdruk op beide schermen en voer het wachtwoord in. Kies **Remember device** voor de proef met een volledig afgesloten desktop. Dit bewaart de apparaatidentiteit in de systeemkluis.
8. Klik op **Connect**. Controleer op de laptop onder **Devices** de aanvraag, apparaatnaam, korte ID, het adres en de rechten. Klik op **Allow this session**. Iedere nieuwe verbinding vraagt opnieuw toestemming.
9. Open op de desktop **Projects** en selecteer het gedeelde project onder de laptopnaam. Controleer **Threads** en **Files**. De extra tabbladen verschijnen alleen bij de toegekende rechten. De knop in de titelbalk brengt je terug naar de verbindingsinstellingen.

Onder **Log** filter je op korte apparaat-ID, fouten en tijd. **Refresh** toont de nieuwste honderd treffers. **Older** bladert terug. **Preview export** toont het aantal treffers en maximaal vijf voorbeelden. **Save local export** schrijft alle treffers uit die momentopname naar een nieuw JSON-bestand. Meldingen die daarna binnenkomen, vallen buiten dat bestand.

## De fysieke kwartierproef

- Start een voldoende lange taak met het testmodel en controleer op de laptop of de thread zichtbaar is. Noteer de threadnaam, het tijdstip en de laatste bevestigde uitvoer.
- Sluit de desktop volledig af. Laat de laptop op netstroom met Zed geopend. Minimaliseer het venster gedurende minstens vijftien minuten. Controleer daarna op de laptop de vorderingen en eventuele open toestemmingsvragen.
- Start hetzelfde desktopprofiel opnieuw, verbind en keur de nieuwe aanvraag lokaal goed. Controleer dat de oorspronkelijke thread, opdracht en uitvoer terugkomen. Start de taak tijdens deze controle geen tweede keer.
- Herhaal de proef met **Terminal** en een onschadelijke testopdracht. Keur de exacte opdracht op de laptop goed. Controleer dat het proces één keer start en dat de uitvoer terugkomt.
- Test wifi-uitval apart terwijl de desktopapp open blijft. Typ een concept, verbreek de verbinding en bewerk op de laptop hetzelfde bestand. Vergelijk beide versies na het verbinden. Een concept dat alleen op de desktop bestaat, blijft in het geheugen tot je de app afsluit en valt buiten de laptopback-up.
- Kies na afloop **Disconnect** op de desktop. Stop op de laptop het delen en kies **Standalone** om terug te keren naar lokaal gebruik. Het beëindigen van een sessie laat aangenomen laptopwerk doorlopen. Het bewust stoppen van de server kan dat werk beëindigen.

## Resultaten en open controles

De drie duurproeven zijn vóór de laatste verwerking van `dev` geslaagd. Bij de agentproef is de toestand van de client na het verbreken volledig leeggemaakt. Het testmodel bleef aan de laptopkant elke minuut tekst aan dezelfde opdracht toevoegen. De client kreeg na opnieuw verbinden pas na toestemming de oorspronkelijke thread, opdracht-ID en alle vijftien tussenberichten terug. De actuele testresultaten staan bij de pull request.

De GPUI-proeven voor de laptop en de desktop omvatten veertien scenario’s voor de server en acht voor de bediening. De controles zijn met tien verschillende uitvoeringsvolgordes herhaald. De controle van de instellingen bevestigt dat alle 555 instellingen en de volgorde van de 18 paginagroepen behouden zijn.

| Onderdeel | Aangetoond met geïsoleerde tests | Nog controleren op echte apparatuur |
| --- | --- | --- |
| Agent | Een native Zed-thread met testmodel blijft actief terwijl de client weg is. Nieuwe toestemming herstelt de oorspronkelijke uitvoer. De zijbalk kan dezelfde actieve sessie openen. | Werkelijk lokaal model, geminimaliseerd venster, uitschakelen van een tweede computer en langdurig streamen. |
| Proces en terminal | Een afzonderlijk Windows-proces en de geïntegreerde terminal blijven vijftien echte minuten actief. Opnieuw verbinden start geen tweede uitvoering. | Controle met een ander Windows-apparaat, interactieve shell en een fysiek verbroken verbinding. |
| Toegang | Tests met echte versleutelde loopbackverbindingen, verkeerde identiteit en wachtwoord, verlopen en vervangen aanvragen, twee gelijknamige apparaten, intrekken, blokkeren en heropenen van de administratie. | Privé-LAN, firewall, daadwerkelijke IP-wissel, beide Windows-kluizen en wachtwoordvervanging. |
| Model | De tests controleren de luisterpoort en eigenaar van een echt tijdelijk proces op Windows. Een externe modelserver wordt geweigerd. De tests voor sleutelvervanging gebruiken testgegevens. | Meet vanaf de desktop welke poorten bereikbaar zijn. Probeer de overstap en annulering met een apart proefmodel. |
| Opdrachten | Registratie vóór uitvoering, dezelfde opdracht-ID na verlies van een bevestiging, geweigerde opslag, herstart, verlopen resultaat en onbekende uitkomst. Grote antwoorden komen in volgorde terug. | Onderbreek echte wifi voor ontvangst, tussen registratie en bevestiging en tijdens uitvoering. Test een volle proefschijf. |
| Beslissingen | Twee afzonderlijk toegelaten clients zien dezelfde agentvraag. De tweede keuze en herhaling kunnen de eerste beslissing niet veranderen. | Gelijktijdige bediening op beide schermen en een vraag die tijdens handmatige slaap open blijft staan. |
| Bestanden | Twee opeenvolgende opslagacties, een onopgeslagen laptopbuffer, concurrerende wijzigingen, vertraagde bestandsmeldingen en een verouderde conflictknop. | Test echte projecten, achtergrondbewerkingen door andere programma's en de gewenste rechten per map. |
| Second Brain | Beide clients vinden dezelfde nieuwe gedeelde notitie. Herhalen levert één notitie op. Een mapwissel pauzeert delen. Git-sync van de notities blijft gepauzeerd in Server-modus. Lokale Git-proeven lopen in tijdelijke repositories. | Bestaande notitie-indeling, zoekindex na herstel en de gewenste Git-werkwijze op de twee apparaten. |
| Afsluiten | GPUI-proeven voor sluiten, Quit, herladen, herstarten, mislukte of geannuleerde opslag en nieuwe taken terwijl de waarschuwing openstaat. | Bedien het echte kruisje, Alt+F4, Escape en Enter. Controleer het laatste venster en een extra venster. |
| Energie | Een echte Windows-notificatiethread start en stopt. Tests simuleren netstroom, batterij, kritieke lading, vergrendeling, ontwaken en een wisselend netwerkprofiel. | Haal de voeding los, vergrendel, forceer slaap en controleer na ontwaken de taken, modelpoort en nieuwe aanvraag. |
| Logboek | Een proef met 407 meldingen controleert drie pagina’s met 203 passende meldingen. De export blijft gelijk na een nieuwe melding. Opslaan over een bestaand bestand wordt geweigerd. | Vergelijk tijdstippen en verbindingsnummers van twee computers en test langdurige belasting. |
| Back-up | Versleutelde archieven, controle van inhoud, Git-geschiedenis, gekoppelde worktrees, SQLite met actief schrijflogboek, notities en agentwijzigingen. Een gesimuleerde opslagfout spaart het goede herstelpunt. Een later beschikbare tweede bestemming ontvangt dezelfde kopie. | Een echte NAS, schijf zonder ruimte, lange paden en herstel op een andere laptop. |
| Versies | Incompatibele protocolversies en ontbrekende vereiste functies worden geweigerd vóór projecttoegang. Handmatige Windows-updates blijven beschikbaar. | Twee werkelijk verschillende builds, ARM64 en terugkeer naar de vorige programmaversie na een mislukte update. |

## Vergelijken en herstellen

Geef overeenkomstige mappen op beide computers dezelfde **Comparison name**. Je kunt lokale mappen in **Backups** opnemen zonder ze te delen. Geef bij een gekoppelde Git-worktree expliciet de gedeelde Git-map op. Controleer de lijst met uitgesloten gegevens voordat je begint. De standaardbewaring is 24 uurpunten, 7 dagpunten en 4 weekpunten. Automatisch kopiëren werkt zolang Zed in Server-modus open is en een bestemming is ingesteld.

Stop het delen en verbreek de clientverbinding. Kies een `.zedbackup` en voer op een andere computer de apart bewaarde herstelcode in. Kies **Verify and compare**, bekijk de verschillen en geef daarna een **nog niet bestaande** herstelmap op. **Confirm restore to new folder** schrijft de gecontroleerde versie daarheen.

Controleer de uitgepakte gegevens voordat je iets overneemt. De bestaande projecten en live databases worden niet vervangen. De apparaatadministratie, blokkades, sessies en opdrachtregistratie blijven buiten het archief. Er is geen automatische samenvoeging, ingebruikname van een hersteld profiel of terugdraaiprocedure voor de applicatie.

## Herhaalbare controles voor ontwikkelaars

Voer deze opdrachten uit in PowerShell 7 vanuit de werkboom. De korte controle omvat de regeltelling, rustfmt, Git, de zes nieuwe onderdelen, SQLite, de bestaande modelinstellingen, de keuze van de systeemkluis en de gerichte integratietests. Met `-Long` lopen de drie kwartierproeven parallel na de korte controles. Gebruik `-Offline` als de afhankelijkheden al lokaal beschikbaar zijn.

```powershell
./script/check-personal-network-size.ps1 -Verbose
./script/test-personal-network.ps1 -Offline -Long
```

De limiet van 500 regels geldt voor alle nieuwe en gewijzigde bestanden, inclusief bestaande bronbestanden en tests. Het controlescript vergelijkt met `origin/dev` en meldt de gegenereerde `Cargo.lock` afzonderlijk. Gebruik voor een vaste vergelijking `-Base b354e857ff03` bij beide scripts. De laatste meting vond 658 handmatig onderhouden bestanden met maximaal 498 regels.

Met `-Full` draait het script de volledige standaardtests van de achttien betrokken pakketten en twee aanvullende lokale tests. De optie `-Long` voegt de drie echte kwartierproeven toe. De bredere controle gebruikt een apart testprofiel, een Windows-zoekpad met de benodigde ontwikkelprogramma’s en de volgende opdrachten. Laat `-Offline` of `--offline` weg als Cargo nog afhankelijkheden moet ophalen.

```powershell
./script/test-personal-network.ps1 -Offline -Full -Long
$env:ZED_DEVELOPMENT_USE_KEYCHAIN = '1'
$env:CI = 'true'
$env:USE_POSTGRES = '0'
cargo fmt --all -- --check
cargo nextest run --workspace --locked --offline --no-fail-fast --no-tests=warn --test-threads=8
cargo test --workspace --doc --locked --offline --no-fail-fast
```

Voer de opdrachten uit in een apart Windows-testaccount met een leeg Zed-profiel. Laat `ZED_APP_DIR_NAME` bij deze tests oningesteld. Een aangepaste naam schakelt de ingebouwde telemetrie uit, terwijl de tests daarvan een lokale testserver gebruiken. Op Windows moeten ook `powershell.exe` en `more.com` bereikbaar blijven voor de kindprocessen. Een te lang zoekpad kan die programma’s buiten bereik brengen. Gebruik voor Clippy het bestaande `./script/clippy` vanuit Git Bash. De controle voor de achttien betrokken pakketten omvat alle functies en testdoelen, met waarschuwingen als fouten.

De Windows-proef gebruikt de x64-uitvoer van `script/personal-windows-release.ps1` met `-PortableOnly`. Controleer iedere nieuwe ZIP met het bijbehorende bestand `SHA256SUMS.txt`. Zet bij een eigen debugbuild voor het starten `$env:ZED_DEVELOPMENT_USE_KEYCHAIN = '1'` in PowerShell. De geoptimaliseerde proefversie gebruikt de systeemkluis al.

## Opsplitsing van de bestaande bestanden

De kolom **Voor** telt de regels in de oorspronkelijke proefversie. **Nu** telt de regels in het oorspronkelijke bestand na de opsplitsing en de verwerking van de wijzigingen uit `dev`. De laatste kolom linkt naar het grootste bestand van elk Rust-onderdeel, inclusief de tests.

| Bestand | Voor | Nu | Grootste bestand na opsplitsing |
| --- | ---: | ---: | ---: |
| [`acp_thread/src/acp_thread.rs`](../../crates/acp_thread/src/acp_thread.rs) | 27.114 | 309 | [453](../../crates/acp_thread/src/tests/follow_up.rs) |
| [`agent/src/agent.rs`](../../crates/agent/src/agent.rs) | 10.982 | 317 | [421](../../crates/agent/src/project_context.rs) |
| [`agent_ui/src/conversation_view.rs`](../../crates/agent_ui/src/conversation_view.rs) | 23.520 | 192 | [481](../../crates/agent_ui/src/conversation_view/authentication.rs) |
| [`agent_ui/src/local_agents_ui.rs`](../../crates/agent_ui/src/local_agents_ui.rs) | 1.985 | 318 | [318](../../crates/agent_ui/src/local_agents_ui.rs) |
| [`agent_ui/src/local_models.rs`](../../crates/agent_ui/src/local_models.rs) | 1.454 | 304 | [304](../../crates/agent_ui/src/local_models.rs) |
| [`agent_ui/src/local_server_ui.rs`](../../crates/agent_ui/src/local_server_ui.rs) | 907 | 356 | [356](../../crates/agent_ui/src/local_server_ui.rs) |
| [`agent_ui/src/thread_metadata_store.rs`](../../crates/agent_ui/src/thread_metadata_store.rs) | 4.652 | 451 | [455](../../crates/agent_ui/src/thread_metadata_store/tests/archived_worktrees.rs) |
| [`second_brain/src/sync.rs`](../../crates/second_brain/src/sync.rs) | 1.267 | 421 | [421](../../crates/second_brain/src/sync.rs) |
| [`second_brain/tests/git_sync.rs`](../../crates/second_brain/tests/git_sync.rs) | 894 | 168 | [351](../../crates/second_brain/tests/git_sync/synchronization.rs) |
| [`second_brain_ui/src/second_brain_page.rs`](../../crates/second_brain_ui/src/second_brain_page.rs) | 673 | 442 | [442](../../crates/second_brain_ui/src/second_brain_page.rs) |
| [`settings_ui/src/page_data.rs`](../../crates/settings_ui/src/page_data.rs) | 11.954 | 234 | [472](../../crates/settings_ui/src/page_data/appearance/fonts.rs) |
| [`settings_ui/src/settings_ui.rs`](../../crates/settings_ui/src/settings_ui.rs) | 8.200 | 353 | [455](../../crates/settings_ui/src/page_view.rs) |
| [`title_bar/src/title_bar.rs`](../../crates/title_bar/src/title_bar.rs) | 1.767 | 321 | [386](../../crates/title_bar/src/projects.rs) |
| [`workspace/src/multi_workspace.rs`](../../crates/workspace/src/multi_workspace.rs) | 2.399 | 428 | [444](../../crates/workspace/src/multi_workspace/sidebar.rs) |
| [`workspace/src/workspace.rs`](../../crates/workspace/src/workspace.rs) | 22.379 | 407 | [498](../../crates/workspace/src/render.rs) |
| [`zed/src/main.rs`](../../crates/zed/src/main.rs) | 2.519 | 237 | [436](../../crates/zed/src/app_startup.rs) |
| [`zed/src/zed.rs`](../../crates/zed/src/zed.rs) | 10.868 | 204 | [412](../../crates/zed/src/zed/tests/open_paths.rs) |
| [`Cargo.toml`](../../Cargo.toml) | 1.084 | 491 | 491 |
| [`Cargo.lock`](../../Cargo.lock) | 24.188 | 24.189 | Automatisch gegenereerd |

Twee andere bestanden kwamen door de wijzigingen vanuit `dev` boven de grens. De tests van [`local_engine.rs`](../agent_ui/src/local_engine.rs) staan nu [apart](../agent_ui/src/local_engine/tests.rs). Daarmee ging het hoofdbestand van 551 naar 440 regels. De [controle van de notitiemap](../second_brain_ui/src/store/folder.rs) heeft een eigen module, waardoor [`store.rs`](../second_brain_ui/src/store.rs) van 509 naar 438 regels ging.

De gedeelde afhankelijkheden staan in het centrale manifest. Eenmalige declaraties staan bij het pakket dat ze gebruikt. De optimalisaties per pakket voor ontwikkelbuilds staan in [de Cargo-configuratie](../../.cargo/config.toml). De vergelijking met `cargo metadata --locked` gaf dezelfde 258 werkruimteleden en dezelfde 1.494 opgeloste Windows-pakketten, inclusief versies en functies.

De uitzondering is de [gezamenlijke lockfile van Cargo](https://doc.rust-lang.org/cargo/reference/workspaces.html). De extra regel kwam uit `dev`. De versies met en zonder opsplitsing leveren op dezelfde basis exact hetzelfde lockbestand op. Handmatig verdelen zou de reproduceerbare build met `--locked` verbreken.

De Windows-controle van lokale paden in Second Brain staat in [project.rs](../second_brain/src/project.rs). Het herkennen van [Git-remotes](../second_brain/src/project/remotes.rs) is daarbij verplaatst naar een afzonderlijke module.

## Grenzen van deze eerste versie

- De client gebruikt een projectweergave voor threads, tekstbestanden, gedeelde notities en opdrachten. De terminal voert afzonderlijk goedgekeurde opdrachten op de laptop uit. Er is geen interactieve externe shell.
- Bestanden moeten deelbaar zijn en mogen maximaal 256 KiB bevatten. De grens voor de volledige geserialiseerde opdracht is 256 KiB. Een bewerking kan die grens eerder bereiken. Verborgen, uitgesloten en privébestanden en koppelingen blijven buiten de bestandsweergave.
- Kies voor deze proef de ingebouwde agent met de door Zed beheerde lokale modelserver. Andere agentproviders en eigen externe modelprocessen zijn niet gekwalificeerd.
- Er is geen Windows-dienst. Afsluiten, slaap en stroomuitval kunnen werk onderbreken. Controleer bij **Outcome unknown** de bestanden en uitvoer voordat je zelf opnieuw een opdracht geeft.
