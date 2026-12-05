# Suorituskyvyn mittaaminen

Mittaa käyttäjän havaitsemat erot natiivin Rust-sovelluksen release-käännöksellä ja Python-prototyypillä samalla Windows-koneella. Käytä samaa projektin tilannekuvaa ja kirjaa tiedostojen lukumäärä sekä koko. Vertaa samaa toimintoa ja pidä mallin tila samana molemmissa ajoissa.

| Mittari | Mittaus |
| --- | --- |
| Käynnistyminen | Prosessin käynnistyksestä siihen, kun ensimmäinen käyttönäkymä vastaanottaa syötettä. Raportoi kylmäkäynnistykset ja lämpimät käynnistykset erikseen. |
| Muisti | Sovelluksen työjoukko tyhjäkäynnillä ja huippu projektin avaamisen sekä haun aikana. Ilmoita lapsiprosessien työjoukko erikseen. |
| Suuren projektin vaste | Aika projektin avaamiseen, ensimmäiseen hakutulokseen ja uusintahakuun. Pidä hakulause ja projektin tila samana ja kirjaa mahdollinen indeksin käyttö. |
| Agentin vaste | Aika pyynnöstä ensimmäiseen tapahtumaan ja ensimmäiseen näkyvään vastaukseen. Erota sovelluksen käsittely ja mallin vaste. |

Kirjaa testikone, versiot, mittaustapa, toistomäärä ja mediaani sekä hajontaa kuvaava luku, kun otos riittää. Vertaa ennen ja jälkeen, jos muutos koskee kriittistä polkua. Jos tulos heikkenee, tarkista kustannuksen syy ja kirjaa hyväksytyn kompromissin peruste.

## Ensimmäisen Windows-käyttöliittymän käynnistysmittaus

Windows 11 Home 10.0.26200, Intel Core i5-8250U, Python 3.12.10 ja Rustin release-käännös. Viisi vuoroteltua ajoa ilman projektia tai mallia. Rustin valmius tarkoittaa, että Windows tunnisti pääikkunan. Pythonin valmius tarkoittaa, että paikallinen TCP-portti hyväksyi yhteyden. Python-prototyypin selain käynnistettiin pois käytöstä. Prosessien työjoukko luettiin valmiushetkellä ilman lapsiprosesseja.

| Prosessi | Käynnistys, mediaani (vaihteluväli) | Työjoukko, mediaani (vaihteluväli) |
| --- | --- | --- |
| Rustin työpöytäikkuna | 83 ms (73–110 ms) | 13,0 MiB (8,9–14,2 MiB) |
| Pythonin HTTP-palvelin | 568 ms (564–1 630 ms) | 42,3 MiB (40,5–42,6 MiB) |

Mittaus koskee kolmen paneelin eframe-käyttöliittymää edeltänyttä Windows-ikkunaa. Mittaus vertailee prosessien omia valmiuspisteitä. Selainkäyttöliittymän päästä päähän -käynnistystä, suurten projektien vasteita ja malliajon muistihuippua ei mitattu.

## Prototyypin käyttöliittymän siirron jälkeen

Sama kone, release-käännös, ikkuna ilman projektia ja mallia. Viisi peräkkäistä ajoa kummallakin versiolla. Käynnistys on aika prosessin käynnistyksestä siihen, kun Windows näyttää pääikkunan. Työjoukko luettiin kolme sekuntia myöhemmin ja suoritinaika mitattiin sitä seuraavilta viideltä sekunnilta.

| Versio | Käynnistys, mediaani (vaihteluväli) | Työjoukko, mediaani (vaihteluväli) | Suoritin tyhjäkäynnillä, yhden ytimen osuus |
| --- | --- | --- | --- |
| Ennen siirtoa | 735 ms (472–873 ms) | 95,6 MiB (95,4–103,2 MiB) | 0,3 % (0,0–3,1 %) |
| Siirron jälkeen | 587 ms (414–724 ms) | 96,3 MiB (96,1–97,2 MiB) | 1,2 % (0,6–15,0 %) |

Uusi versio kysyy mallipalvelimen tilan kahden sekunnin välein. Tyhjäkäynnin kasvun syytä ei eritelty.

`tests/benchmark_native.py`, 2 001 tiedostoa ja 1,8 Mt: ensimmäinen indeksointi Rustilla 4,3 s ja Pythonilla 20,7 s. Haun mediaani oli Rustilla 153 ms ja Pythonilla 324 ms, prosessin käynnistys mukaan lukien. Indeksointi ajettiin kerran kummallakin.

## Projektin kartan jälkeen

Intel Core i5-8250U, Windows 11 Home 10.0.26300, release-käännös 5.12.2026. Ajat sisältävät prosessin käynnistyksen. Muisti on prosessin työjoukon huippu yhdestä ajosta. Kysymysten ajat ovat viiden ajon mediaaneja.

| Projekti | Kartan lähdekoodi | Ensimmäinen indeksointi | `explain` | Laaja `impact` | Muistin huippu | Tietokanta |
| --- | --- | --- | --- | --- | --- | --- |
| SIECode ilman prototyyppiä | 19 000 riviä | 1,5 s | 208 ms | 229 ms | 15,5 MiB | 2,9 MiB |
| Newtonsoft.Json (C#) | 197 000 riviä | 9,3 s | 1,7 s | 4,6 s | 32,9 MiB | 29 MiB |

`tests/benchmark_native.py`, 2 001 tiedostoa: ensimmäinen indeksointi Rustilla 7,7 s ja Pythonilla 20,3 s, haun mediaani 190 ms ja 332 ms. Ennen karttaa Rustin indeksointi kesti 4,3 s. Lisäaika kuluu määrittelyjen ja viittausten lukemiseen ja tallennukseen. Se maksetaan kerran, koska myöhemmin luetaan vain muuttuneet tiedostot.

### Yhteyksien tarkkuus

`tests/map_accuracy.py` vertaa kartan funktioiden välisiä yhteyksiä Rust-kääntäjän MIR-tulosteeseen. SIECoden omassa koodissa kääntäjä näkee 1 671 yhteyttä 540 funktion välillä. Kartta löysi varmoina 1 630 (97,5 %) ja mahdollisina 19, ja 22 puuttui. Varmoista yhteyksistä 5 ja mahdollisista 11 ei ollut kääntäjän tulosteessa. Jäsennintä kehitettiin samalla koodilla, joten tulos voi olla muissa projekteissa heikompi. Muille kielille vastaavaa vertailua ei ole tehty.

### Luettavan tekstin määrä

Kymmenen kysymystä SIECodesta, esimerkiksi mitä Stop-painikkeesta tapahtuu ja miten viesti päätyy mallille. Kartan vastaukset olivat yhteensä 14 000 merkkiä, kun mukaan lasketaan väärin arvattujen nimien vastaukset. Kunkin kysymyksen ensimmäinen asiaan kuuluva tiedosto kokonaan luettuna olisi ollut yhteensä 269 000 merkkiä. Vertailu on karkea: agentti voi lukea tiedostosta vain osan, ja kartan jälkeenkin se lukee kohdat, joita se muuttaa. Oikean mallin kanssa säästöä ei ole mitattu.

### Pienemmät mallit kartan kanssa ja ilman

`tests/claude_benchmark.py` kysyy kahdeksan kysymystä SIECoden lähdekoodista sellaisena kuin se oli commitissa `df2bb90`. Jokaisen vastauksen oikeat nimet ja rivit on tarkistettu lähdekoodista. Ehdot: pelkät Read, Glob ja Grep (*ilman*), kartta MCP-työkaluna (*tarjottu*) ja kartta sekä SIECoden järjestelmäkehotteeseen lisäämä ohje (*kartta*). Claude Code 2.1.334, yksi ajo kustakin kysymyksestä, summat kahdeksasta kysymyksestä.

| Malli ja ehto | Oikein | Työkalukutsut | Työkalujen tulos, merkkiä | Syötetokenit | Hinta | Aika |
| --- | --- | --- | --- | --- | --- | --- |
| Haiku, ilman | 100 % | 53 | 144 000 | 432 000 | 0,027 $ | 113 s |
| Haiku, tarjottu | 100 % | 31 | 64 000 | 243 000 | 0,015 $ | 76 s |
| Haiku, kartta ja `find` | 100 % | 27 | 36 000 | 256 000 | 0,013 $ | 72 s |
| Sonnet, ilman | 81 % | 28 | 77 000 | 230 000 | 0,273 $ | 89 s |
| Sonnet, tarjottu | 100 % | 17 | 24 000 | 153 000 | 0,164 $ | 66 s |
| Sonnet, kartta ja `find` | 100 % | 15 | 20 000 | 135 000 | 0,141 $ | 58 s |

Kartta puolitti hinnan ja työkalukutsut kummallakin mallilla, ja syötetokenit vähenivät noin 40 %. Sonnet ilman karttaa antoi kahdessa kysymyksessä rivinumerot ilman funktioiden nimiä. Ne eivät olleet vääriä, mutta tarkistus vaatii nimet. Pienemmillä malleilla tarjottu kartta riitti: ne käyttivät sitä ilman järjestelmäkehotteen ohjetta.

Ensimmäisessä ajossa kysymykset, joissa ei ollut koodin nimeä (Stop-painike, mallin asetukset), alkoivat yleiskuvalla ja jatkuivat tekstihaulla. Siksi kartta sai `find`-kysymyksen. Sen jälkeen Sonnet vastasi asetuskysymykseen yhdellä kutsulla neljän sijaan ja Stop-kysymykseen neljällä seitsemän sijaan. Haiku käy Stop-polun yhä läpi noin kymmenellä kutsulla, koska se lukee pysäytyksen toteutuksen. Ajo tuotti myös kaksi korjausta: kartta hyväksyy nimen, jonka edessä on määrittelyn laji (`method a::B::c`), ja testien apufunktiot eivät enää näy testeinä.

### Paikallinen malli

`tests/local_benchmark.py` ajaa samat kysymykset, koodaustehtävät ja kahden istunnon tehtävät SIECoden omalla agentilla. Malli: Qwen3.6-35B-A3B (unsloth UD-Q4_K_M), TurboQuant-llama-server, 178 072 tokenin konteksti, `--reasoning off`, lämpötila 0,6. SIECode käynnisti palvelimen itse tallennetuilla asetuksilla. Kone: RTX 3080 Ti 12 Gt, Ryzen 9 5900X, 32 Gt, Windows 10. Malli latautui 42 sekunnissa ja käytti 11,3 Gt näyttömuistia ja 12,8 Gt keskusmuistia. Yksi ajo kustakin tehtävästä, 5.12.2026. Kontekstitokenit ovat jokaisen mallikutsun kontekstin summa.

Ensimmäinen ajo paljasti kolme vikaa, jotka korjattiin ennen toista ajoa: karttatyökalulle annettiin prosessityökalun operaatiot, paikallisagentin `history_search` haki vain nykyisestä tehtävästä, ja kehote neuvoi karttaa ylimalkaisesti. Toisessa ajossa kehote nimeää, mikä karttakysymys sopii mihinkin pyyntöön, ja käskee hakea aiemman keskustelun, kun käyttäjä viittaa siihen.

| Ehto | Kysymykset oikein | Koodaus ratkaistu | Kahden istunnon tehtävät | Työkalukutsut (kysymykset + koodaus) | Kontekstitokenit (kysymykset + koodaus) | Aika (kysymykset + koodaus) |
| --- | --- | --- | --- | --- | --- | --- |
| Ilman karttaa | 86 % | 3/6 | 0/3 | 216 | 3 136 000 | 1 119 s |
| Kartta, ensimmäinen ajo | 88 % | 4/6 | 0/3, korjauksen jälkeen 1/3 | 199 | 2 323 000 | 968 s |
| Kartta, korjattu agentti | 88 % | 5/6 | 1/3 | 142 | 1 255 000 | 665 s |
| Kartta, silmukkavahti, sisennyksen sieto ja historia ilman työvaiheita | 86 % | 5/6, 5/6, 4/6 | 2/3 | 122–168 | 1 007 000–1 753 000 | 630–869 s |
| Ensimmäisen istunnon jatkaminen | | | 3/3 | | | |

Korjattu agentti ratkaisi koodaustehtävistä viisi kuudesta, kun ilman karttaa ratkesi kolme. Se luki 60 % vähemmän kontekstia ja käytti 41 % vähemmän aikaa. `path`-kysymykseen riitti yksi karttakutsu, kun ensimmäisessä ajossa kutsuja oli 24. Kahden istunnon tehtävissä jokainen toinen istunto haki nyt ensin aiemman keskustelun ja löysi vaatimukset. Kaksi kolmesta epäonnistui silti toteutukseen: malli jakoi nimen vain alaviivoista eikä `walk`-tehtävän toteutus täyttänyt kaikkia sääntöjä. Jatkettu istunto, jossa kaikki oli yhä kontekstissa, ratkaisi kaikki kolme. Paikallisella mallilla historia siis löytyy, mutta sen soveltaminen on heikompaa kuin Claudella.

Viimeisellä rivillä on kolme koodausajoa, ja kysymykset kerran. Ensimmäisessä koodausajossa (5/6) oli vasta silmukkavahti ja muokkausvihjeet, kahdessa muussa myös sisennyksen sieto. Samaan aikaan korjattiin kolme asiaa. Agentti kertoo mallille, kun täsmälleen sama kutsu epäonnistuu kolmannen kerran, ja pysähtyy viidennellä. Muokkaus, joka osuu yhteen kohtaan vain sisennystä lukuun ottamatta, tehdään siihen: malli oli kirjoittanut 18 välilyöntiä 17:n sijaan ja yrittänyt samaa viidesti vihjeestä huolimatta. Historiaan tulee paikallisagentin arkistosta vain keskustelu. Aiemmin uusi istunto luki edellistä viesti kerrallaan, työkalukutsu kerrallaan, eikä löytänyt sovittua ennen vertailun silmukkavahtia. `callers` epäonnistui kaikissa ajoissa.

#### Sama malli Claude Codessa

Claude Code ajettiin samaa llama-serveriä vasten (`ANTHROPIC_BASE_URL`, yksi ajo kerrallaan). Samat tehtävät, sama malli ja sama kone, joten ero tulee agentista.

| Agentti | Kysymykset oikein | Työkalukutsut | Koodaus ratkaistu | Kahden istunnon tehtävät |
| --- | --- | --- | --- | --- |
| Claude Code ilman SIECodea | 63 % | 87 | 3/6 | 0/3 |
| Claude Code ja SIECoden kartta ja historia | 89 % | 42 | 3/6 | 2/3 |
| Claude Code, ensimmäinen istunto jatkuu | | | | 2/3 |
| SIECoden oma agentti | 86 % | 55 | 5/6, 5/6, 4/6 | 2/3 |

Kartta ja historia auttavat paikallista mallia Claude Codessakin: kysymyksistä oikein 63 %:sta 89 %:iin puolella kutsuista, ja uusi istunto jatkoi työtä yhtä hyvin kuin jatkettu istunto. Koodauksessa SIECoden oma agentti ratkaisi samalla mallilla enemmän kuin Claude Code. Ensimmäisten ajojen heikkous oli siis enemmän agentin kuin mallin. Claude Coden koodaus- ja istuntotulokset ovat yhdestä ajosta.

Kumpikaan ehto ei ratkaissut `database`-kysymystä: se pyytää 17 funktiota, ja malli luetteli niistä kolme. Ilman silmukkavahtia yksi ensimmäisen ajon kahden istunnon tehtävä jatkui 37 minuuttia ja 193 kutsua, koska rikkinäinen `history_get` epäonnistui 40 kertaa. Toisessa ajossa vahti pysäytti kaksi ajoa: toinen luki samaa tiedostoa kahdeksan kertaa, toinen yritti samaa epäonnistuvaa muokkausta viidesti.

### Työn jatkaminen uudessa istunnossa

`tests/claude_session_benchmark.py` jakaa kolme tehtävää kahteen istuntoon. Ensimmäisessä istunnossa käyttäjä antaa vaatimukset tai vikailmoituksen ja pyytää vain osan työstä. Toinen istunto saa pelkän jatkopyynnön, kuten "Make the fix we discussed last time". Tarvittava tieto on sanottu vain ensimmäisessä istunnossa, ei koodissa. Toisen istunnon ehdot: uusi istunto ilman SIECodea, uusi istunto SIECoden kartan ja keskusteluhistorian kanssa sekä ensimmäisen istunnon jatkaminen (`--resume`), jossa kaikki on yhä kontekstissa. Jokainen pari toimii omassa kopiossaan, ja tulos tarkistetaan piilotetulla testillä ja koko testisarjalla. Yksi ajo kustakin, luvut ovat toisen istunnon summia kolmesta tehtävästä.

| Malli ja ehto | Ratkaistu | Työkalukutsut | Syötetokenit | Hinta | Aika |
| --- | --- | --- | --- | --- | --- |
| Haiku, uusi istunto | 0/3 | 32 | 353 000 | 0,026 $ | 82 s |
| Haiku, uusi istunto ja SIECode | 3/3 | 22 | 270 000 | 0,020 $ | 74 s |
| Haiku, jatkettu istunto | 3/3 | 14 | 311 000 | 0,027 $ | 78 s |
| Sonnet, uusi istunto | 0/3 | 14 | 140 000 | 0,135 $ | 38 s |
| Sonnet, uusi istunto ja SIECode | 3/3 | 22 | 187 000 | 0,189 $ | 57 s |
| Sonnet, jatkettu istunto | 3/3 | 10 | 126 000 | 0,274 $ | 38 s |

Ilman historiaa kaksi tehtävää kolmesta päättyi kysymykseen, mitä käyttäjä tarkoittaa, ja kolmannessa malli teki vain osan vaatimuksista. Haikun ratkaisu ei myöskään kääntynyt. SIECoden kanssa jokainen istunto aloitti kysymällä `history` ja luki tarvittavat viestit sanatarkasti (`message`), ja jokainen ratkaisi tehtävän. Hinta oli pienempi kuin jatketulla istunnolla, koska vanhaa keskustelua ei luettu kokonaan uudelleen. Tämä osoittaa, että uuden istunnon voi aloittaa ennen kuin pitkä konteksti heikentää laatua, ilman että aiempi työ katoaa.

Historian ensimmäinen luku tämän projektin 48 Mt:n istuntotiedostosta kesti 0,7 s, ja sen jälkeen kysymys vei 0,2 s. Muistitietokanta kasvoi 5 Mt.

### Koodaustehtävät kartan kanssa ja ilman

`tests/claude_coding_benchmark.py` antaa kuusi oikeaa tehtävää tuoreeseen kopioon tästä repositoriosta (commit `8a92793`): funktion uudelleennimeäminen, takaisinkutsun tyypin muutos kaikkiin kutsujiin, kartan uusi operaatio, Python-parametri palvelimelle asti sekä kaksi vikaa oireen kuvauksesta, toinen Rustissa ja toinen Pythonissa. Agentti saa vain lukea ja muokata. Sen jälkeen kopioon lisätään piilotettu testi, ja Rust-tehtävissä ajetaan koko testisarja. Python-tehtävä hyväksytään, kun piilotettu testi menee läpi eikä prototyypin valmiiksi epäonnistuvien testien määrä (13) kasva. Yksi ajo kustakin.

| Malli ja ehto | Ratkaistu | Työkalukutsut | Työkalujen tulos, merkkiä | Syötetokenit | Hinta | Aika |
| --- | --- | --- | --- | --- | --- | --- |
| Haiku, ilman | 5/6 | 52 | 175 000 | 646 000 | 0,039 $ | 141 s |
| Haiku, kartta | 6/6 | 68 | 101 000 | 667 000 | 0,037 $ | 153 s |
| Sonnet, ilman | 6/6 | 49 | 71 000 | 322 000 | 0,395 $ | 124 s |
| Sonnet, kartta | 6/6 | 45 | 67 000 | 306 000 | 0,389 $ | 118 s |

Muokkaustehtävissä kartta ei juuri muuttanut hintaa. Tehtävät nimesivät muutettavan koodin, joten tekstihaku löysi sen yhtä nopeasti, ja Claude Code vaatii lukemaan tiedoston ennen sen muokkaamista. Kumpikin ehto luki tiedostoja riveittäin eikä kokonaan. Hinnan määrää lähinnä kierrosten määrä, koska jokainen työkalukutsu lukee keskustelun uudelleen. Kartta vähensi Haikun työkalujen tulosta 42 %, ja Haiku ratkaisi kartan kanssa kaikki tehtävät. Ilman karttaa sen `callers`-toteutus rikkoi olemassa olevan testin. Yhden ajon ero ei vielä todista luotettavuuden paranemista.

### Claude Code kartan kanssa ja ilman

Claude Code 2.1.334, suunnittelutila, työkaluina Read, Glob ja Grep sekä kartta MCP:n kautta. Yksi ajo kustakin, joten tulokset ovat suuntaa antavia.

| Kysymys | Ilman karttaa | Kartta ja ohje järjestelmäkehotteessa |
| --- | --- | --- |
| Mitä pitää muuttaa, jos `project_search::walk` antaa myös tiedoston koon? | 14 työkalukutsua, 30 700 merkkiä työkalujen tulosta, 0,23 $, 38 s | 4 kutsua, 8 600 merkkiä, 0,09 $, 18 s |
| Mitä tapahtuu, kun käyttäjä painaa Stop? | 7 kutsua, 15 200 merkkiä, 0,14 $ | 10 kutsua, 21 900 merkkiä, 0,20 $ |

Muutoskysymyksessä kumpikin vastaus nimesi samat neljä muutettavaa kohtaa. Vastaus ilman karttaa sisälsi lisäksi muutaman sivuhuomion. Stop-kysymys alkaa sanasta, joka ei ole koodissa nimenä. Claude kysyi kartalta vain yleiskuvan ja haki loput tekstihaulla. Kartta auttaa siis, kun kysymys koskee nimettyä koodia, mutta ei korvaa tekstihakua. Ilman järjestelmäkehotteen ohjetta Claude ei käyttänyt karttaa lainkaan, ja kustannus oli sama kuin ilman karttaa.
