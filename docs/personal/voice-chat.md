# Praten met een agent

Naast de verstuurknop staan twee knoppen. Ze staan ook op de pagina **New thread**.

| Knop | Wat doet hij |
| --- | --- |
| Microfoon (**Dictate**) | Je woorden komen in het berichtvak. Je verstuurt zelf. |
| Golfjes (**Voice Chat**) | Je praat met de agent. Na een pauze gaat je bericht weg en het antwoord wordt voorgelezen. |

De eerste keer vraagt Zed om de spraakmodellen te downloaden (ongeveer 617 MB). Ze komen in de map `voice` in de datamap van Zed Personal.

## Tijdens een voice chat

Boven het berichtvak staat een balk die toont wat er gebeurt: luisteren, denken, voorlezen of werken.

- Praat door een antwoord heen om het te onderbreken. **Skip** stopt alleen het voorlezen.
- Praat je terwijl de agent aan het werk is, dan komt je bericht in de wachtrij.
- Zeg "Stop" of klik op **Stop work** om het werk te stoppen.
- **Mute** zet de microfoon uit. Antwoorden worden nog voorgelezen.
- **End** stopt de voice chat.
- Vraagt de agent toestemming, dan klik je die zelf aan. Dat gaat niet met je stem.

De microfoon gaat vanzelf uit als de chat niet meer in beeld is, en na 5 minuten stilte.

Is er geen model gekozen, dan blijven je woorden in het berichtvak staan. Is het lokale model niet bereikbaar, dan kun je het opnieuw proberen of een ander model kiezen. Zed kiest nooit zelf een betaald model.

## Een taak starten

Zeg tijdens een voice chat bijvoorbeeld:

- "Laat Claude de README bijwerken."
- "Vraag Codex om de tests te draaien."
- "Start een taak om de build te maken in OwnCord."
- "Start a task to fix the login page."

Zed toont eerst de taak, met het project en de agent. Zeg "ja" of "nee", of klik. Je kunt ook iets wijzigen: "nee, met Codex" of "in OwnCord".

- Noem je geen project, dan is het het project van deze chat. Een ander project hoeft niet open te zijn, maar Zed moet het kennen.
- Noem je geen agent, dan neemt Zed de agent van de vorige keer. Dat kan een betaald abonnement zijn. Je ziet de agent altijd in de vraag.
- De taak is een gewone chat en loopt op deze pc op de achtergrond. In de lijst staat **Working**, **Needs your input** of **Ready for review**.
- Zed zegt het ook als een taak klaar is of iets van je nodig heeft, zolang je aan het praten bent.
- Namen en woorden als "README" verstaat het spraakmodel soms verkeerd. Kijk daarom even naar de vraag voor je "ja" zegt.

## Instellingen

Onder **AI > Voice**: eerst vragen voor een taak start, de agent voor nieuwe taken, melden hoe het met taken gaat, antwoorden voorlezen, de stem (met **Listen** hoor je een voorbeeld), de microfoon, uitzetten na stilte en de spraakmodellen verwijderen.

Je stem wordt op deze pc omgezet in tekst. De tekst gaat daarna naar de agent van die chat, net als een getypt bericht.

## Gebruikte modellen

| Onderdeel | Model | Licentie |
| --- | --- | --- |
| Verstaan | [Parakeet TDT 0.6b v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) van NVIDIA, omgezet naar INT8 door sherpa-onnx | CC-BY-4.0 |
| Voorlezen | [Supertonic 3](https://huggingface.co/Supertone/supertonic-3) van Supertone, omgezet naar INT8 door sherpa-onnx | Zie `LICENSE` in de gedownloade map |
| Horen wanneer je stopt | [Silero VAD](https://github.com/snakers4/silero-vad) | MIT |

De modellen draaien op [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0) en ONNX Runtime (MIT).
