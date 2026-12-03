# SIECode

Kehitä SIECodea natiivina Rust-sovelluksena. [Dokumentaation hakemisto](docs/README.md) ohjaa muutoksen kannalta oikeisiin ohjeisiin.

1. Lue [arkkitehtuuri](docs/architecture.md) ja etsi nykyiset toteutukset, kutsujat ja testit ennen muutosta. Hae sekä ominaisuuden nimellä että sen käsittelemän datan tai rajapinnan nimellä.
2. Pidä kullakin toiminnolla yksi omistava moduuli. Laajenna olemassa olevaa toteutusta. Jos korvaat sen, siirrä kutsujat ja poista vanha tuotantopolku samassa muutoksessa, kun yhteensopivuus sen sallii.
3. Pidä käyttöliittymässä esitys ja syötteen käsittely. Anna projektin, tallennuksen, lupien ja agenttien omistajille päätösvalta omasta tilastaan. Säilytä virheiden, keskeytyksen ja uudelleenyrityksen merkitys moduulirajojen yli.
4. Suosi suoria kutsuja ja selkeitä tyyppejä. Perustele uusi riippuvuus, rinnakkainen toteutus tai uusi abstraktio sillä konkreettisella tarpeella, jonka se ratkaisee.
5. Tarvittaessa päivitä [siirtotaulukko](docs/migration.md) ja arkkitehtuurin omistajuuskartta. Tarkista toteutus [kehitysohjeen](docs/development.md) mukaan. Käytä [mittausohjetta](docs/performance.md), kun muutos vaikuttaa käynnistykseen, muistiin, indeksointiin tai käyttöliittymän vasteeseen.

`SIECodePythonProto/` on toiminnallinen vertailukohta. Kansiossa työskentelyyn pätee lisäksi sen oma `AGENTS.md`.
