# Praten met een agent

1. Open een chat en klik op de microfoon in het berichtvak.
2. De eerste keer vraagt Zed om de spraakmodellen te downloaden (ongeveer 617 MB). Ze komen in de map `voice` in de datamap van Zed Personal.
3. Praat. Je woorden verschijnen terwijl je praat. Als je stopt, wordt het bericht verstuurd en het antwoord voorgelezen.

Praat je door een antwoord heen, dan stopt het voorlezen en gaat je nieuwe bericht weg. Met **Stop** gaat de microfoon uit. Dat gebeurt ook als de chat niet meer in beeld is.

Is er geen model gekozen of bereikbaar, dan blijft je tekst in het berichtvak staan en meldt Zed dat. Kies een model en verstuur daarna.

Instellingen staan op de AI-pagina onder **Voice**: antwoorden voorlezen, automatisch versturen en de stem.

Je stem wordt op deze pc omgezet in tekst. De tekst gaat daarna naar de agent van die chat, net als een getypt bericht.

## Gebruikte modellen

| Onderdeel | Model | Licentie |
| --- | --- | --- |
| Verstaan | [Parakeet TDT 0.6b v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) van NVIDIA, omgezet naar INT8 door sherpa-onnx | CC-BY-4.0 |
| Voorlezen | [Supertonic 3](https://huggingface.co/Supertone/supertonic-3) van Supertone, omgezet naar INT8 door sherpa-onnx | Zie `LICENSE` in de gedownloade map |
| Horen wanneer je stopt | [Silero VAD](https://github.com/snakers4/silero-vad) | MIT |

De modellen draaien op [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0) en ONNX Runtime (MIT).
