# Instellingen gelijk houden op je pc's

Je thema, lettertypes, indeling, editorvoorkeuren, sneltoetsen, eigen thema's en snippets gaan mee via je privé-repo van de Second Brain. Ze staan daar in `settings/pcs/`, met één bestand per pc.

> Gaan je notities rechtstreeks tussen je laptop en desktop (zie [My PCs](my-pcs.md))? Dan staat deze sync uit en houdt elke pc zijn eigen instellingen.

## Eén keer instellen

1. Clone je privé-repo op elke pc.
2. Open **Second Brain** in het linkermenu en kies die map.
3. Open **Settings > General > Sync Between PCs**.
4. Klik op de pc met de juiste instellingen op **Share with all my PCs**.
5. Klik op de andere pc op **Use the shared settings here**. Van je oude instellingen wordt eerst een kopie gemaakt.

## Daarna

- Een wijziging blijft op de pc waar je ze maakt, tot je op **Share with all my PCs** klikt. Andere pc's nemen ze dan vanzelf over.
- Heb je iets op een pc anders gezet, dan blijft dat zo. De pagina toont wat verschilt.
- De kopie staat in de datamap van Zed, in `settings_sync/before-using-shared`.

## Wat nooit meegaat

- API-sleutels, providers, modellen en modeladressen
- agents, MCP-servers, taken en extensies
- paden, de shell van de terminal en omgevingsvariabelen
- formatters en sneltoetsen die een programma kunnen starten

De lijst met wat wel meegaat staat in `crates/settings_sync/src/filter.rs`. Bij het ontvangen wordt die lijst opnieuw toegepast, want een agent kan bestanden in de notitiemap aanpassen.
