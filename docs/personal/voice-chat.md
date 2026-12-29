# Praten met een agent

1. Open een chat en klik op de microfoon in het berichtvak.
2. De eerste keer vraagt Zed om de spraakmodellen te downloaden (ongeveer 617 MB). Ze komen in de map `voice` in de datamap van Zed Personal.
3. Praat. Je woorden verschijnen terwijl je praat. Als je stopt, wordt het bericht verstuurd en het antwoord voorgelezen.

Praat je door een antwoord heen, dan stopt het voorlezen en gaat je nieuwe bericht weg. Met **Stop** gaat de microfoon uit. Dat gebeurt ook als de chat niet meer in beeld is.

Instellingen staan op de AI-pagina onder **Voice**: antwoorden voorlezen, automatisch versturen en de stem.

Je stem wordt op deze pc omgezet in tekst. De tekst gaat daarna naar de agent van die chat, net als een getypt bericht.

## Praten vanaf de desktop, spraak op de laptop

Zolang de desktop met de laptop verbonden is, draaien de spraakmodellen op de laptop. De desktop hoeft dan niets te downloaden.

1. Download de spraakmodellen één keer op de laptop: open daar een chat en klik op de microfoon.
2. Verbind de desktop met de laptop, met een project waarvoor de agent is toegestaan.
3. Klik bij een chat van de laptop op **Talk**. De microfoon in een gewone chat op de desktop werkt ook, en gebruikt dan ook de laptop.

Je stem gaat via de versleutelde verbinding naar de laptop en wordt daar niet bewaard. Er kan één apparaat tegelijk praten. Praat je terwijl de agent op de laptop nog bezig is, dan stopt het voorlezen en wordt je bericht verstuurd zodra de agent klaar is.

Beide pc's hebben dezelfde versie van Zed Personal nodig.

## Gebruikte modellen

| Onderdeel | Model | Licentie |
| --- | --- | --- |
| Verstaan | [Parakeet TDT 0.6b v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) van NVIDIA, omgezet naar INT8 door sherpa-onnx | CC-BY-4.0 |
| Voorlezen | [Supertonic 3](https://huggingface.co/Supertone/supertonic-3) van Supertone, omgezet naar INT8 door sherpa-onnx | Zie `LICENSE` in de gedownloade map |
| Horen wanneer je stopt | [Silero VAD](https://github.com/snakers4/silero-vad) | MIT |

De modellen draaien op [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0) en ONNX Runtime (MIT).
