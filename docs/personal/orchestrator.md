# Eén projectchat voor Zed Personal

Je geeft de coördinator een opdracht, bijvoorbeeld “Maak zoeken sneller, controleer de import en werk de README bij.” De coördinator verdeelt het werk. Je krijgt de uitkomst, een fout of een vraag in de projectchat. Je kunt bij elke taak de details bekijken.

**Dit is een ontwerp met een geteste motor.** De vier afbeeldingen zijn voorstellen. De schermen zijn nog niet gebouwd. De namen, limieten, tijden, bedragen en aantallen in de voorbeelden zijn verzonnen. Alle knoppen, meldingen en instellingen zijn in het Engels.

## Projectchat

![Projectchat met links projecten en losse chats, in het midden een vraag om toestemming en rechts de taken en weeklimieten](./orchestrator/project-chat.png)

Links staat **Usage** onder **Local Agents** in het vaste menu. Bij elk project zie je of er een vraag is of werk loopt. Losse chats staan onder **Other chats**.

Rechts blijft **Tasks** zichtbaar. Er zijn geen aparte tabbladen voor chat en taken. Elke groep heeft een teller en een pijl om de groep te openen of te sluiten.

| Groep                | Wat je ziet                                                      |
| -------------------- | ---------------------------------------------------------------- |
| **Needs your input** | Een vraag, een fout of een stap waarvan de uitkomst onzeker is.  |
| **Ready for review** | De taak is klaar en er liggen wijzigingen ter controle.          |
| **Working**          | De taak draait. Je ziet wat ze doet.                             |
| **Waiting**          | De taak wacht bijvoorbeeld op een lokale plek of op een subtaak. |
| **Done**             | Het werk is afgerond. Deze groep begint dichtgeklapt.            |

Elke regel toont de taaknaam, het model en de huidige activiteit of reden voor wachten. Onderaan zie je bij **Local slots** hoeveel plekken bezet zijn en hoeveel taken wachten. Klik op **Weekly limit left** om **Usage** te openen.

## Een taak openen

![Taakchat voor de zoektests met eigen branch, werkmap en modelkeuze boven de chat en het takenpaneel rechts](./orchestrator/task-chat.png)

Klik op een taak. Alleen de chat in het midden verandert. Bovenaan zie je de branch, de eigen werkmap op de laptop en twee keuzes voor deze taak. Met **Model for this task** kies je het model voor de volgende aanroep. **When local slots are full** bepaalt of de taak wacht of een gekozen cloudmodel mag gebruiken. Klik op de projectnaam om terug te gaan.

De afbeelding toont een verkort voorbeeld. De motor noemt de branch `orchestrator-<taaknummer>` met het volledige unieke nummer. Het streepje voorkomt een conflict als er al een branch `orchestrator` bestaat. Een taak die alleen leest, heeft geen eigen branch nodig.

## Usage

![Usage met de resterende limieten, lokale taken en tokens, geschatte API-waarde en de verdeling per model](./orchestrator/usage.png)

**Left on your plans** toont per abonnement hoeveel er over is en wanneer de limiet opnieuw begint. De vijf uur en de week zijn afzonderlijke perioden. Ontbreekt een waarde, dan staat er **Not available yet**. Na de reset wacht Zed op een nieuwe meting. Een ontbrekende limiet levert dus ook geen volle balk op.

**Done by your local model** toont voor de gekozen periode hoeveel taken lokaal zijn afgerond en hoeveel tokens de laptop heeft verwerkt. De periodekeuze geldt ook voor **By model** en **Estimated API value**. De abonnementsbalken blijven de actuele stand tonen.

**By model** telt elke afgeronde taak één keer bij het model dat de taak afmaakte. Een subtaak is ook een taak. Het plannen en samenvatten door de coördinator telt wel mee voor de tokens, maar levert geen extra afgeronde taak op. Wissel je onderweg van model, dan blijven de tokens van elke aanroep bij het model dat ze verwerkte.

**Estimated API value** vergelijkt het lokale werk met de API-prijs van het gekozen model. Je abonnement blijft even duur. Dit is een schatting en je krijgt geen geld terug. De rekenproef gebruikt de onderstaande fictieve prijzen in dollars per miljoen tokens.

| Soort                 | Miljoen tokens | Prijs |     Waarde |
| --------------------- | -------------: | ----: | ---------: |
| Invoer zonder cache   |             12 | $2,00 |     $24,00 |
| Uitvoer               |            2,4 | $8,00 |     $19,20 |
| Uit cache gelezen     |              3 | $0,20 |      $0,60 |
| Naar cache geschreven |              1 | $2,20 |      $2,20 |
| **Totaal**            |       **18,4** |       | **$46,00** |

Zed telt herhaalde tussenstanden binnen één antwoord één keer per soort. De berekening gebruikt hele miljoensten van een dollar en rondt aan het eind af. Bij ontbrekende prijzen of een onvolledige meting blijft de schatting onbekend.

### Hoe komen we aan de limieten?

Zed haalt de versies op uit de [ACP-catalogus](https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json). De [installatiecode](../../crates/project/src/agent_server_store.rs) kiest een geschikt pakket voor de computer. Op 29 december 2026 kwamen de catalogus en de lokaal geïnstalleerde pakketten van de standaardversie van Zed overeen. In het aparte profiel van Zed Personal waren beide pakketten nog niet geïnstalleerd.

| Abonnement | Gecontroleerde versie                                                                                                 | Welke waarden tellen mee                                                                                               |
| ---------- | --------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| Claude     | [claude-agent-acp 0.120.1](https://github.com/agentclientprotocol/claude-agent-acp/blob/v0.120.1/src/quota-status.ts) | De algemene limieten van het abonnement in `plan`. Een limiet voor één model of extra verbruik telt niet mee.          |
| ChatGPT    | [codex-acp 2.18.0](https://github.com/agentclientprotocol/codex-acp/blob/v2.18.0/docs/account-quota.md)               | De duur van een venster in `codex` bepaalt of het om vijf uur of een week gaat. De eerste waarde kan ook de week zijn. |

Beide versies ondersteunen `quota/status` en `quota/status_update`. De versie kan veranderen en je kunt een andere agent hebben ingesteld. Daarom controleert Zed bij elke bestaande verbinding of de agent de functie aanbiedt. De nieuwe code kan dan op verzoek de stand ophalen en verwerkt binnenkomende updates. Ze start geen agent of chat om verbruik op te vragen.

Een nieuw antwoord vervangt de hele vorige stand. Verouderde antwoorden, dubbele waarden en ongeldige percentages geven geen nieuwe schatting. Bij een accountwissel of verbroken verbinding verdwijnt de oude stand. Zed leest voor dit overzicht geen inloggegevens, sessiebestanden of toegangstokens van andere programma’s.

**Antigravity** krijgt alleen de melding dat het zijn limieten niet deelt en de knop **Open Antigravity**. De motor roept `agy` niet aan.

## Settings

![Settings voor de coördinator met de lokale limiet, de modelregels, drie keuzes per recht en vier aanpasbare API-prijzen](./orchestrator/settings.png)

- **Coordinator model** begint bij het beheerde lokale model op de laptop, bijvoorbeeld Qwen4 35B via llama.cpp. Ook alle taaksoorten beginnen lokaal. **Heavy work** toont in het voorbeeld een bewuste keuze voor Claude.
- **Local slots, including subagents** staat op twee voor alle projecten samen. De coördinator telt mee als hij het lokale model gebruikt. Wie op een antwoord of subtaak wacht, geeft zijn plek vrij.
- **When local slots are full** staat op **Wait**. De instelling geldt voor nieuwe taken. Je kunt per taak een uitzondering kiezen. Bij een modelstoring start geen ander betaald model vanzelf.
- **Permissions** biedt per actie **Always allow**, **Ask first** en **Never**. Lezen en bewerken in de eigen werkmap mogen standaard. **Delete files**, **Run commands**, **Push to GitHub**, **Merge**, cloudgebruik en schrijven in Second Brain vragen eerst toestemming. De rechten van het gedeelde project blijven gelden.
- **API prices** bevat per vergelijkingsmodel vier bewerkbare prijzen. De prijzen in de afbeelding zijn voorbeelden. De motor heeft geen ingebouwde actuele prijslijst.

## Wat Zed al heeft

- De [ingebouwde agent](../../crates/agent/src/personal_host.rs) kan gesprekken openen en volgen. De [chatopslag](../../crates/agent/src/thread_store.rs) bewaart gesprekken. Het [gereedschap voor subagents](../../crates/agent/src/tools/spawn_agent_tool.rs) kan werk uitbesteden.
- Het [modelregister](../../crates/language_model/src/registry.rs) kent de aanbieders en modellen. De [llama.cpp-koppeling](../../crates/language_models/src/provider/llama_cpp.rs) vraagt het tokenverbruik op. [Git in Zed](../../crates/git/src/repository.rs) kan een branch en werkmap aanmaken.
- De [laptopserver en desktopclient](../../crates/personal_network/PROEVEN.md) kennen toestemming per verbinding, projectrechten, vragen en herhaalde opdrachten. De laptop blijft eigenaar van aangenomen werk. De [bestaande server](../../crates/personal_network_ui/src/host/work.rs) vereist een lokaal beheerd model.
- [Second Brain](../../crates/second_brain/src/agent_writes.rs) kan voorstellen controleren, laten goedkeuren en terugdraaien. Het [linkermenu](../../crates/left_menu/src/left_menu.rs) is het uitgangspunt voor de vier ontwerpen.

Wat nog ontbrak, was één wachtrij die de projectchat, de taakchats, de lokale plekken, het modelgebruik en het herstel samen beheert. De nieuwe motor doet dat voor de taken die hij zelf start. Losse chats en bestaande agents buiten de coördinator tellen nog niet mee.

## Hoe de motor werkt

De [coördinator](../../crates/personal_orchestrator/src/personal_orchestrator.rs) en de [quotacontrole](../../crates/personal_quota/src/personal_quota.rs) zijn aparte Rust-onderdelen van de Zed-werkruimte. Er is geen extra programma nodig.

1. De laptop bewaart de opdracht en het nummer van de projectchat. Dezelfde opdracht met hetzelfde nummer na een wifi-storing start geen tweede uitvoering.
2. De coördinator geeft een plan terug. De motor controleert het hele plan voordat hij taken maakt. Elke taak krijgt een eigen gesprek. Een taak mag zelf nog één niveau subtaken maken. Een model kan via het plan geen toestemming geven of een aanbieder kiezen.
3. De motor pakt de oudste taak die kan starten. Bij lokaal werk reserveert hij eerst een plek. Een keuze voor één taak gaat vóór de regel voor dat soort werk. Cloudgebruik vereist daarnaast de ingestelde toestemming.
4. Voor code, tests en zwaar werk legt de motor de Git-commit vast bij het koppelen van het project. De taken van één opdracht beginnen bij diezelfde commit. Git maakt de werkmappen één voor één aan omdat ze de Git-administratie delen. Daarna kunnen de taken parallel werken. De motor controleert de branch en de werkmap voor elke volgende stap. Een andere branch of verdwenen map stopt het werk.
5. Bij een vraag wacht alleen de betrokken taak. Een antwoord hoort bij één project, gesprek en vraag. Na de laatste subtaak vat de coördinator de uitkomsten samen. Een mislukte subtaak blijft als fout zichtbaar.
6. De laptop legt vóór een actie vast wat er gaat gebeuren. Daarna bewaart hij de uitkomst, de volgende stap en de telling samen in SQLite. Na een herstart gaan wachtende taken verder zodra het juiste project weer is gekoppeld. Afgeronde stappen blijven afgerond. Bij twijfel kies je tussen **Already done**, **Retry** en **Deny**. Voor een herhaling gelden de toestemmingen opnieuw.

Voor een laag geheugengebruik leest de motor gesprekken in delen. Hij gebruikt de laatste stappen en korte samenvattingen van subtaken. Een plan mag maximaal twaalf taken bevatten. Een taak stopt na 64 stappen. Er kunnen maximaal 256 openstaande opdrachten en taken zijn.

### Gedeeld geheugen en privacy

De coördinator en de lokale taken delen per project twee notities in Second Brain. Afspraken staan in `memory/agreements.md` en beslissingen in `memory/decisions.md` onder het gekoppelde project. Alleen de laatste regels passen in de context, tot 4 KiB per notitie. Een model mag een korte afspraak of beslissing voorstellen. Second Brain behoudt zijn eigen controle op geheimen, dubbele voorstellen en toestemming. De motor voegt de notities alleen aan lokale modelaanvragen toe.

**Usage** bewaart alleen de taak- en aanroepnummers, het tijdstip, de aanbieder, het model, de telgegevens en of ze volledig zijn. Er staat geen chattekst in de verbruikstabel. De abonnementsstanden blijven in het geheugen van de verbinding. Voor de gesprekken en het herstel bewaart de laptop de opdrachten, antwoorden en stapresultaten apart binnen de lokale database. Die database hoort buiten Git en buiten de gedeelde notitiemap.

De [synchronisatie van persoonlijke instellingen](./settings-sync.md) staat hier los van. De modelkeuzes, rechten, verbruiksgegevens en wachtrij blijven op de laptop. Alleen de goedgekeurde afspraken en beslissingen komen in de gedeelde projectnotities.

## Grenzen en risico’s

- De motor werkt in tests en is nog niet aangesloten op de bediening van Zed. Hij gebruikt eigen gespreksnummers en Zeds modelregister. De koppeling aan de zichtbare chats, de instellingen en de bestaande server moet nog gebeuren.
- Een abonnement op [ChatGPT](https://help.openai.com/en/articles/9039756-managing-billing-for-chatgpt-and-the-api-platform) of [Claude](https://support.claude.com/en/articles/9876003-why-is-claude-api-usage-billed-separately-from-my-paid-claude-plan) geeft niet vanzelf toegang tot het gelijknamige API-model in Zed. De quotamethoden geven alleen informatie over limieten. Een cloudtaak via een abonnement vraagt een aparte koppeling aan de gekozen ACP-agent. Stil overstappen op een betaalde API is een slecht idee.
- Opdrachten die via de desktop binnenkomen blijven in deze fase op het beheerde lokale model, ook de subtaken. Een andere regel voor werk op afstand vraagt een expliciete keuze op de laptop. Cloudmodellen kunnen projecttekst ontvangen. Controleer wat je wilt delen.
- Git-werkmappen scheiden bestanden. Ze delen de Git-opslag en vormen geen beveiligde omgeving. Onopgeslagen wijzigingen gaan niet mee. Twee taken kunnen later hetzelfde bestand willen wijzigen. Controleer verschillen en conflicten voordat je werk samenvoegt. Een test in een aparte werkmap ziet nieuwe code uit een andere taak pas nadat je die wijzigingen overneemt.
- De motor controleert de rechten. De echte uitvoerders voor bestanden, terminal, pushen en samenvoegen zijn nog niet aangesloten. Een willekeurige terminalopdracht met permanente toestemming kan strengere bestandsregels omzeilen. Laat die toestemming op **Ask first** staan.
- Een slapende of afgesloten laptop voert geen werk uit. Een verbroken verbinding met de desktop kan de laptop wel opvangen. Geen programma kan na elke stroomstoring bewijzen dat een externe actie gelukt is. Automatisch opnieuw pushen of samenvoegen zou dan onveilig zijn.

## Wat is getest en wat volgt?

De proeven gebruiken nagemaakte modellen en ACP-agents, tijdelijke Git-projecten en een leeg testnotitieboek. Ze controleren onder meer de wachtrij met één of twee plekken, subtaken, toestemming, herstel na een schrijffout, een modelwissel midden in een taak, afzonderlijke tokenstanden en de schatting van $46. Een lokale test met de echte netwerkcode verbreekt de verbinding, laat de laptop doorwerken en beantwoordt na nieuwe toestemming een vraag van een subtaak.

Je kunt de gerichte proeven herhalen vanuit de hoofdmap van de repository.

```sh
cargo test --locked -p personal_orchestrator -p personal_quota -p agent_servers --lib
```

Er is geen betaald gebruik getest. De proef zegt nog niets over de kwaliteit van de taakverdeling door een echt model, de beschikbare ruimte op je laptop, de limieten van je echte abonnementen of de werking op twee fysieke computers.

1. Beoordeel eerst de vier afbeeldingen.
2. Koppel na goedkeuring de motor aan de bestaande chats, de laptopserver, de lokale modelcontrole en de toegestane gereedschappen. Bouw de vier schermen in Zed.
3. Test daarna op laptop en desktop met een leeg proefproject. Controleer uitval, hervatten, modelwissels en het zichtbaar blijven van vragen. Controleer de abonnementen alleen via de bestaande ACP-verbindingen.
