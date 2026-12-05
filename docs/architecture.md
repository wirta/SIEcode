# Arkkitehtuuri

## Nykyinen Rust-koodi

| Vastuu | Omistaja |
| --- | --- |
| Komentorivin jäsennys, projektipolku ja ohjelmien haku | [src/main.rs](../src/main.rs) |
| Ikkunan tila, taustasäikeiden tapahtumat, lupapyyntöjen välitys ja mallipalvelimen käynnistys | [src/desktop.rs](../src/desktop.rs) |
| Ikkunan piirto: keskustelu, viestikenttä, muutokset ja tapahtumat, kehys, asetukset, ikkunan oma otsikkopalkki sekä yhteiset värit, painikkeet ja vierityspalkit | [chat](../src/desktop/chat.rs) · [composer](../src/desktop/composer.rs) · [inspector](../src/desktop/inspector.rs) · [shell](../src/desktop/shell.rs) · [settings](../src/desktop/settings.rs) · [titlebar](../src/desktop/titlebar.rs) · [theme](../src/desktop/theme.rs) |
| Paikallisagentin työkalut, luvat ja mallisilmukka | [src/local_agent.rs](../src/local_agent.rs) |
| Paikallisagentin pysyvä työmuisti, arkisto ja kontekstin tiivistys | [src/journal.rs](../src/journal.rs) |
| llama-server-yhteys, suoratoisto ja työkalukutsujen kokoaminen | [src/local_model.rs](../src/local_model.rs) |
| Mallin asetukset ja prototyypin asetusten tuonti | [src/model_settings.rs](../src/model_settings.rs) |
| Lähdekoodin listaus, sivutettu luku, rakenne ja tekstihaku agentille | [src/source_tools.rs](../src/source_tools.rs) |
| Projektin indeksi: muuttuneiden tiedostojen tunnistus ja tekstihaku | [src/project_search.rs](../src/project_search.rs) |
| Projektin kartta: määrittelyt, niiden yhteydet ja kysymyksiin vastaaminen | [src/code_map.rs](../src/code_map.rs) |
| Kartan tarjoaminen muille agenteille MCP-palvelimena | [src/mcp.rs](../src/mcp.rs) |
| Agenttien aiemmat keskustelut: Claude Coden istuntotiedostojen ja paikallisagentin arkiston haku ja sanatarkka luku | [src/agent_history.rs](../src/agent_history.rs) |
| Lähdekoodin jäsennys määrittelyiksi ja viittauksiksi | [src/code_parser.rs](../src/code_parser.rs) · [tokens](../src/code_parser/tokens.rs) · [rust](../src/code_parser/rust.rs) · [typed](../src/code_parser/typed.rs) (C#) · [script](../src/code_parser/script.rs) (JS ja TS) · [python](../src/code_parser/python.rs) |
| Projektitiedostojen rajaus, välittömät muokkaukset varmuuskopioineen, hyväksyntä ja palautus | [src/file_review.rs](../src/file_review.rs) |
| Komennon ajo, tulosteen keruu, aikaraja ja lapsiprosessien rajaus | [src/agent_process.rs](../src/agent_process.rs) |
| Keskustelun pitkäkestoiset prosessit, esimerkiksi kehityspalvelin | [src/processes.rs](../src/processes.rs) |
| Codexin ja Claude Coden protokollat ikkunassa | [src/agent_bridge.rs](../src/agent_bridge.rs) |
| Codexin ja Claude Coden terminaalikäynnistys ja istuntoargumentit | [src/agent.rs](../src/agent.rs) |
| Keskusteluluettelo, tietokantayhteys ja vanhan SIEForge-arkiston luku | [src/memory.rs](../src/memory.rs) |
| Komentorivin Git-tarkastelu | [src/review.rs](../src/review.rs) |

## Vastuut Rust-siirrossa

Työpöytäikkuna piirtää prototyypin kolmen paneelin rakenteen eframella ja Glow-renderöinnillä. Logo ja maskotti ovat kansiossa `assets` prototyypin SVG-tiedostojen kopioina. [VT323-fontti](../assets/VT323-Regular.ttf) on mukana [OFL-lisenssillä](../assets/VT323-OFL.txt). Windowsin kansiovalitsin käyttää järjestelmän omaa valintaikkunaa.

- **Käyttöliittymä** esittää projektin ja keskustelun tilan. Se välittää käyttäjän toimet sovelluksen komentopolulle ja käyttää samaa polkua riippumatta valitusta agentista.
- **Projektin käsittely** omistaa polkujen rajauksen, tiedosto-operaatiot ja muutosten tarkistuksen sekä palautuksen. Projektin tilaa muuttavat toiminnot käyttävät samaa omistajaa kaikista käyttöliittymän näkymistä.
- **Keskustelu ja SIE-muisti** omistavat haun, tallennetut viestit, havainnot ja kontekstin tiivistyksen. Tallenna alkuperäisen aineiston viite, kun aktiivinen konteksti tiivistyy.
- **Agentti-integraatiot** sovittavat Codexin, Claude Coden ja paikallisen mallin tapahtumat sovelluksen käyttötapauksiin. Pidä palvelukohtaiset protokollat niiden omissa sovittimissa. Yhdistä vain merkitykseltään yhtenevät tapahtumat. Säilytä agenttikohtaiset istuntotunnisteet ja lupapyyntöjen merkitys.

## Projektin kartta

Tietokanta sisältää vain sen, mitä kukin tiedosto itse sanoo: määrittelyt, tuonnit ja kirjoitetut viittaukset. Tiedostojen väliset yhteydet selvitetään vasta kysyttäessä. Siksi tiedoston muuttuessa riittää lukea se uudelleen, eikä vanhentuneita yhteyksiä jää. `project_search::sync` ajetaan ennen jokaista hakua ja karttakysymystä, joten muokkaajien ei tarvitse ilmoittaa muutoksistaan.

Jäsennin on oma, eikä se käytä kääntäjää tai ulkoista kirjastoa. Kielet jakavat merkkien luvun, lausekkeet ja nimien seurannan. Uusi kieli tarvitsee rivin `LANGUAGES`-taulukkoon ja oman määrittelyjen lukijan. Kun jäsentimen tulos muuttuu, kasvata vakiota `code_parser::VERSION`, jotta vanhat indeksit luetaan uudelleen.

Yhteys on varma, kun nimi tai arvon tyyppi johtaa määrittelyyn. Jos arvon tyyppiä ei tunneta, harvinainen nimi antaa mahdollisen yhteyden. Yleiset nimet, kuten `get`, jätetään silloin pois. C#:n ylikuormitukset käsitellään yhtenä, koska argumenttien tyyppejä ei päätellä.

Sanoista koodiin vievä `find` käyttää indeksin tekstihakua (`project_search::best_files`) ja nimeää jokaisen osuman ympäröivän määrittelyn. Kartan kuvaus agentille on vakiossa `code_map::DESCRIPTION`. Paikallisagentti ja MCP-palvelin käyttävät samaa kuvausta. `Agent::attach_map` liittää palvelimen Claude Coden ja Codexin käynnistyksiin.

Kartan operaatiot `history` ja `message` kuuluvat `agent_history`-moduulille, ja `code_map::query` ohjaa ne sille ennen koodi-indeksin päivitystä. Moduuli lukee Claude Coden istuntotiedostot (JSON-rivejä) vain lukien ja paikallisagentin `agent_archive`-taulun yhteen tekstihakuun projektin muistitietokannassa (`.siecode/local.sqlite`). Hakemisto on johdettu tieto: alkuperäiset tiedostot pysyvät lähteenä. Jokainen kysymys lukee ensin tiedostoihin lisätyt kokonaiset rivit. Jos tiedosto on lyhentynyt, se luetaan alusta. Claude Coden tiedostomuoto ei ole dokumentoitu rajapinta, joten sen tulkinta on yhdessä funktiossa (`claude_messages`), ja testi kuvaa odotetun muodon. Codexin istuntoja ei vielä lueta. Paikallisagentin työkalut `history_search` ja `history_get` käyttävät samaa hakemistoa, joten paikallisagentti löytää myös aiemmat tehtävänsä ja Claude Coden istunnot. Paikallisagentin arkistosta hakemistoon tulee vain käyttäjän ja agentin kirjoittama teksti, ei työkalukutsuja tuloksineen, jotta uusi istunto lukee keskustelun eikä työvaiheita. Työmuisti (`journal`) omistaa vain aktiivisen ikkunan, arkiston kirjoittamisen ja tiivistyksen.

Paikallisagentin mallisilmukka (`local_agent::work`) seuraa samoja työkalukutsuja (`Repeats`). Kun täsmälleen sama kutsu epäonnistuu kolmannen kerran, mallille kerrotaan, ettei sitä pidä toistaa, ja viidennellä kerralla tehtävä pysähtyy virheeseen. Saman lukukutsun toistosta muistutetaan, mutta laskuri nollautuu, kun jokin tiedosto muuttuu, koska uudelleenluku on silloin oikein. Jos muokkauksen vanha teksti ei osu mihinkään mutta vastaa rivi riviltä yhtä kohtaa sisennystä ja rivien lopun välilyöntejä lukuun ottamatta, `file_review::edit` tekee muokkauksen siihen, siirtää uuden tekstin sisennyksen samalla tavalla ja kertoo tästä tuloksessa. Muuten virhe kertoo, missä teksti on: osumien rivit tai lähimmät rivit numeroituina. Paikalliset mallit toistivat aiemmin epäonnistunutta muokkausta tai hakua jopa tunnin.

`local_model` omistaa llama-serverin elinkaaren. Palvelin liitetään Windowsin job-objektiin, joten se päättyy SIECoden mukana. `siecode model` ja `siecode ask` käynnistävät sen tallennetuilla asetuksilla samalla funktiolla kuin työpöytäsovellus (`start_server`), ja `ModelSettings::can_start` kertoo kaikille, voiko mallin käynnistää.

Päivitä yllä oleva omistajuustaulukko oikeilla poluilla sitä mukaa, kun vastuut siirtyvät Rustiin. Pidä esityksen, tallennuksen ja agentin riippuvuudet yksisuuntaisina. Tee siirrettävän toiminnon virhe- ja keskeytyspolku näkyväksi kutsujalle.
