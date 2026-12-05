# Siirto Pythonista Rustiin

Käytä Python-prototyyppiä käyttäytymisen vertailukohtana. Päivitä rivi vasta, kun Rust-ominaisuus on saatavilla normaalista käyttöpisteestä ja rivin käyttötapaus on tarkistettu.

Paikallisagentti on tarkistettu käsikirjoitetulla mallipalvelimella. Oikealla GGUF-mallilla sitä ei ole ajettu, joten vastausten laatu ja työkalujen käyttö oikean mallin kanssa ovat varmistamatta.

| Ominaisuus | Vertailukohta | Nykytila Rustissa ja hyväksymisnäyttö |
| --- | --- | --- |
| Natiivi käyttöliittymä | [index.html](../SIECodePythonProto/static/index.html) | [Ikkuna](../src/desktop.rs) noudattaa prototyypin asettelua, värejä ja toimintoja: keskustelut, suoratoistettu vastaus, työkaluvaiheet, lupapyyntö, kuvaliitteet, muutokset ja diffit, tapahtumat, komentotuloste ja asetussivut. Näkymiä on verrattu prototyypin kuvakaappauksiin. |
| Paikallisagentti | [native_agent.py](../SIECodePythonProto/native_agent.py) · [native_loop.py](../SIECodePythonProto/native_loop.py) | [Rust-agentti](../src/local_agent.rs) listaa, lukee, hakee, muokkaa, ajaa komentoja, hallitsee prosesseja, katsoo kuvia ja käyttää muistia. Ajon aikana voi lähettää uuden ohjeen, ja keskeytynyttä tehtävää voi jatkaa. Testit kattavat nämä polut. |
| SIE-muisti | [memory_engine.py](../SIECodePythonProto/memory_engine.py) | [Työmuisti](../src/journal.rs) lisää viestejä muuttamatta aiempia, tiivistää vasta tokenirajalla ja säilyttää alkuperäisen aineiston haettavana. Vanhaa SIEForge-keskustelua voi jatkaa, ja sen tietokanta avataan vain lukemista varten. |
| Symbolien suhdeverkko | [project_index.py](../SIECodePythonProto/project_index.py) | [Kartta](../src/code_map.rs) kertoo paikallisagentin `map`-työkalulla ja komennolla `map` projektin rakenteen, määrittelyn yhteydet, muutoksen vaikutukset ja kutsuketjut. Se kattaa Rustin, C#:n, JavaScriptin, TypeScriptin ja Pythonin. Rust-yhteyksiä on verrattu kääntäjän tulosteeseen. Muut kielet on tarkistettu testeillä, ja C#:n ja TypeScriptin vastauksia on lisäksi katsottu julkisissa projekteissa. |
| Muutosten tarkistus ja palautus | [live_workspace.py](../SIECodePythonProto/live_workspace.py) | [Muokkaukset](../src/file_review.rs) ovat heti voimassa ja varmuuskopioituja. Hyväksyntä ja palautus tarkistavat ulkoiset muutokset. Isäntäkomentojen tekemiä muutoksia ei varmuuskopioida, kuten ei prototyypissäkään. |
| Pitkäkestoiset prosessit | [process_runtime.py](../SIECodePythonProto/process_runtime.py) | [Prosessit](../src/processes.rs) kuuluvat keskusteluun ja päättyvät ikkunan mukana. Käynnistys, syöte ja uudelleenkäynnistys vaativat aina luvan. |
| Mallipalvelin | [model_runtime.py](../SIECodePythonProto/model_runtime.py) | Ikkuna tunnistaa käynnissä olevan palvelimen ja voi käynnistää ja pysäyttää omansa. Käynnistys oikealla llama-serverillä on varmistamatta. |
| Codex ja Claude Code | Codexin app-server ja Claude Coden stream-json | [Sovitin](../src/agent_bridge.rs) välittää vastaukset, lupapyynnöt ja istunnon jatkamisen ikkunaan. Testit käyttävät testiprosesseja. Kirjautuneet istunnot ovat varmistamatta. |

## Siirtämättä

- `diagnostics`: staattinen syntaksitarkistus. Agentti voi ajaa projektin oman kääntäjän tai tarkistimen `run`-työkalulla.
- `browser` ja `desktop`: selaimen ja työpöydän ohjaus.
- `semantic_link`: agentin itse kirjaamat yhteydet ja tarkoitukset.
- Diagnostiikan vienti, generointijäljet ja komentojen täydet lokitiedostot.

Vanha JSON-protokolla, vaihtoehtoiset moottoritilat ja upotusvektorit jätettiin tarkoituksella pois.

## Tietoiset erot

- Ikkunassa ei ole Git-diff-painiketta, polkukenttää eikä Codexin ja Claude Coden ehdotuspainiketta, koska prototyypissä ei ole niitä. Komennot `changes`, `preview`, `propose-codex` ja `propose-claude` toimivat komentorivillä.
- Painikkeiden täytöt, ikonit, keskusteluluettelo ja lämpimät sävyt noudattavat alkuperäistä [suunnitelmaa](SIECode.pdf) prototyypin sijaan. Himmeä teksti on suunnitelmaa vaaleampi, jotta se on luettavissa.
- Sivupaneelien leveyttä voi muuttaa vetämällä paneelien välistä reunaa. Kaksoisnapsautus palauttaa oletusleveyden. Leveyksiä ei tallenneta.
- Lupapäätöksestä jää keskusteluun yksi rivi. Tulostealue näkyy vasta, kun tulostetta tai prosesseja on.
- Ikkunalla on oma otsikkopalkki Windowsin palkin sijaan. Ikkunaa siirretään yläreunan tyhjästä alueesta ja sen kokoa muutetaan reunoista.
- Muutokset ja tapahtumat ovat aluksi pienennettyinä. Otsikon laskuri kertoo rivien määrän.
- `run` hyväksyy yksirivisen komennon lisäksi monirivisen PowerShell-skriptin, joka näkyy lupapyynnössä kokonaan. Yksirivisen komennon voi sallia keskustelun ajaksi. Skriptit ja pitkäkestoiset prosessit kysyvät luvan joka kerta.
- Codexin ja Claude Coden pyyntö katkeaa vasta, kun agentti on ollut hiljaa 15 minuuttia. Luvan odotusta ei lasketa.
- Uusi tiedosto säilyttää mallin antamat rivinvaihdot.

Alkuperäinen projektidata säilytetään siirron ajan. Käytä migraation varmistuksessa kopiota. Jos prototyypin käyttäytyminen muuttuu perustellusti, kirjaa muutos ja sen vaikutus tähän.
