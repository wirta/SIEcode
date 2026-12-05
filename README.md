# SIECode

[Kehittäjädokumentaatio](docs/README.md) · [Ohjeet koodausagenteille](AGENTS.md)

SIECode on natiivi Rust-sovellus Windowsille. Vasemmalla valitaan keskustelu, keskellä työskennellään paikallismallin, Codexin tai Claude Coden kanssa, ja oikealla näkyvät tapahtumat ja tiedostomuutokset. Agentin oma terminaali on käytettävissä asetuksista.

SIECode pitää projektista koneluettavaa karttaa: mitä projektissa on, mikä käyttää mitäkin ja mihin muutos vaikuttaa. Paikallisagentti kysyy kartalta ja lukee vain tarvitsemansa kohdat, joten koko koodia ei tarvitse lukea joka kerta uudelleen.

## Käyttö

Tarvitset Rust-työkalut kääntämiseen ja valitun agentin natiivin komentoriviohjelman. Git tarvitaan muutosten tarkasteluun. Windowsissa SIECode etsii agentin `.exe`-tiedoston PATHista. Vaihtoehtoisesti aseta absoluuttinen polku ympäristömuuttujaan `SIECODE_CODEX` tai `SIECODE_CLAUDE`.

```powershell
cargo build --release --locked
.\target\release\siecode.exe gui
.\target\release\siecode.exe codex --project C:\Projects\MyApp
.\target\release\siecode.exe claude --project C:\Projects\MyApp --last
.\target\release\siecode.exe codex --resume SESSION_ID -- "Jatka keskeneräistä työtä"
.\target\release\siecode.exe local --project C:\Projects\MyApp
.\target\release\siecode.exe changes --project C:\Projects\MyApp
.\target\release\siecode.exe ask --project C:\Projects\MyApp -- "Selitä tämä ratkaisu"
.\target\release\siecode.exe history --project C:\Projects\MyApp
.\target\release\siecode.exe inspect-codex --project C:\Projects\MyApp -- "Tutki projektin käynnistyspolku"
.\target\release\siecode.exe inspect-claude --project C:\Projects\MyApp -- "Tutki projektin käynnistyspolku"
.\target\release\siecode.exe pending --project C:\Projects\MyApp
.\target\release\siecode.exe map --project C:\Projects\MyApp -- "explain Store.Save"
```

`--project` käyttää oletuksena nykyistä hakemistoa. Ilman aloitusviestiä avautuu agentin normaali interaktiivinen näkymä. `--last` jatkaa valitun agentin viimeisintä projektin istuntoa. Nimen tai tunnisteen voi antaa komennolla `--resume`. Käytä Codexissa `--resume ID`, jos haluat antaa jatkoviestin jo käynnistyksessä. Kirjaudu agenttiin sen omalla CLI:llä, jos kirjautumista pyydetään.

`local` käyttää Codexin `--oss`-tilaa. Määritä paikallinen mallipalvelu Codexissa ja käytä kyseiselle palvelulle yhteensopivaa mallia. Se käyttää Codexin istuntohistoriaa, joten valitse tarvittaessa paikallinen istunto tunnisteella. [Codexin komentoriviviite](https://learn.chatgpt.com/docs/cli/reference) · [Claude Coden komentoriviviite](https://code.claude.com/docs/en/cli-reference)

`changes` näyttää Git-tilan ja diffit sekä indeksissä olevista että työpuun muutoksista. Seurannan ulkopuoliset tiedostot näkyvät nimellä.

Windowsissa sovellus avaa työpöytäikkunan myös ilman komentoriviargumentteja. Valitse projekti yläreunan **CHANGE**-painikkeesta tai käynnistä komennolla `siecode gui --project POLKU`. Valitse malli tai agentti alareunasta, kirjoita viesti ja lähetä se nuolella tai Ctrl+Enterillä. F11 vaihtaa koko näytön tilaan ja takaisin.

### Paikallinen malli

Avaa **SETTINGS** ja sivu **MODEL**. Anna llama-serverin `.exe`-tiedoston polku sekä GGUF-tiedosto tai Hugging Face -mallin nimi. **Import prototype settings** tuo Python-prototyypin asetukset. SIECode käynnistää palvelimen tarvittaessa. Jos palvelin on jo käynnissä valitussa portissa, SIECode käyttää sitä ja näyttää tilan **EXTERNAL**. Pysäytys kohdistuu vain SIECoden itse käynnistämään palvelimeen. Kuvat vaativat multimodaalisen projektorin.

Jos tallennettuja asetuksia ei ole, oletukset luetaan muuttujista `SIECODE_LLAMA_PORT`, `SIECODE_LLAMA_MODEL`, `SIECODE_LLAMA_SERVER` ja `SIECODE_LLAMA_GGUF`.

Paikallisagentti lukee projektia ja muokkaa tiedostoja suoraan. Jokainen muokkaus varmuuskopioidaan. Oikeassa reunassa näet diffin ja voit hyväksyä tai palauttaa tiedoston. Komentorivillä samat toiminnot ovat `pending`, `preview -- TIEDOSTO`, `approve -- TIEDOSTO` ja `revert -- TIEDOSTO`.

Isäntäkomennot ovat estettyjä, kunnes sallit ne sivulla **PERMISSIONS**. Sen jälkeenkin komento kysyy luvan. **Allow in conversation** sallii täsmälleen saman yksirivisen komennon samassa keskustelussa, kunnes SIECode suljetaan tai komennot estetään. Sallittu komento ajaa projektin senhetkiset tiedostot, myös agentin muokkaamat. Agentti voi ajaa myös monirivisen PowerShell-skriptin, ja lupapyyntö näyttää sen kokonaan. Asetus palaa pois päältä, kun SIECode käynnistetään uudelleen. Komentoja ei eristetä, eikä niiden tekemiä muutoksia varmuuskopioida.

Voit lähettää uuden ohjeen agentin työskennellessä. Keskeytettyä tehtävää voi jatkaa. Keskustelut tallentuvat projektin kansioon `.siecode`. Vanhat SIEForge-keskustelut näkyvät samassa luettelossa, eikä niiden tietokantaa muuteta.

`ask` ajaa saman agentin komentorivillä ilman isäntäkomentoja. `history -- HAKUSANA` hakee arkistoista. Jatka keskustelua komennolla `ask --resume TEHTÄVÄTUNNISTE -- VIESTI`.

### Projektin kartta

Kartta kattaa Rustin, C#:n, JavaScriptin, TypeScriptin ja Pythonin. Anna kysymys yhtenä lainattuna argumenttina komennolle `map`:

- `find SANAT`: sanoista koodiin, esimerkiksi `find stop button`. Vastaus listaa määrittelyt, joiden nimessä tai kuvauksessa sanat ovat, ja rivit, joilla ne esiintyvät, kunkin ympäröivän funktion nimellä.
- `overview` tai `overview KANSIO`: tiedostot, niiden tarkoitus ja riippuvuudet
- `explain NIMI`: mitä määrittely tekee, mitä se käyttää ja mikä käyttää sitä
- `impact NIMI`: mihin muutos vaikuttaa ja mitkä testit kattavat sen
- `path MISTÄ MIHIN`: kutsuketju kahden kohdan välillä
- `history` tai `history SANAT`: projektin aiemmat keskustelut, Claude Coden ja SIECoden oman agentin. Ilman sanoja vastaus listaa viimeisimmät istunnot ja kohdan, johon kukin jäi. Sanoilla se listaa osuvimmat viestit numeroineen.
- `message NUMERO [KOHTA]`: yksi viesti sanatarkasti, sivu kerrallaan, ja sen naapurit samassa istunnossa

Ennen jokaista vastausta SIECode lukee uudelleen tiedostot, joiden koko tai muokkausaika on muuttunut. Sillä ei ole väliä, mikä ohjelma muutti niitä. Vastaus erottaa varmat yhteydet mahdollisista. Puuttuva yhteys ei todista, ettei sellaista ole.

Kun SIECode käynnistää Claude Coden tai Codexin, se antaa kartan agentille MCP-palvelimena (`siecode mcp`). Kartta vain lukee, joten agentti saa käyttää sitä kysymättä. Claude Coden järjestelmäkehotteeseen lisätään ohje käyttää karttaa ennen hakua ja lukemista. Ilman ohjetta Claude ei käyttänyt karttaa. Codexin liitäntää ei ole kokeiltu, koska Codexia ei ollut asennettuna.

Claude Code tallentaa jokaisen istunnon omaan kansioonsa (`%USERPROFILE%\.claude\projects`). SIECode lukee nämä tiedostot muuttamatta niitä, joten `history` löytää myös SIECoden ulkopuolella käynnistetyt istunnot ja kysyvän istunnon oman alun, joka on jo tiivistetty pois sen kontekstista.

Oman Claude Code -istunnon voi liittää karttaan projektikansiossa:

```powershell
claude mcp add siecode -- C:\Polku\siecode.exe mcp
```

### Codex ja Claude Code

Codex ja Claude Code käyttävät omaa asennustaan ja kirjautumistaan. Ikkuna näyttää niiden vastaukset ja lupapyynnöt. Asetusten **Open agent terminal** avaa agentin oman terminaalin. Komennot `propose-codex` ja `propose-claude` tallentavat muutokset ehdotuksina, jotka tulevat voimaan vasta hyväksyttäessä.

Python-prototyyppi on kansiossa [SIECodePythonProto](SIECodePythonProto/README.md). Katso [siirtotaulukosta](docs/migration.md) Rust-version ominaisuudet ja avoimet käyttötapaukset.
