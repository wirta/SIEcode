# Kehitys ja tarkistus

## Ennen muutosta

Etsi nykyinen omistaja [arkkitehtuurista](architecture.md). Etsi `rg`:llä toteutus, sen kutsujat ja ominaisuuteen liittyvät testit. Siirrossa tarkista myös [Python-vastine](migration.md). Vertaa samoja käyttötapauksia, tallennusmuotoja ja virhetilanteita ennen kuin yhdistät toteutuksia.

## Muutoksen aikana

- Käytä olemassa olevia tietotyyppejä, virheitä ja palvelurajoja, kun niiden merkitys vastaa käyttötapausta.
- Jos kaksi kutsujaa tarvitsevat saman säännön, toteuta sääntö sen tilan omistajassa ja kutsu sitä molemmista. Samannäköinen koodi voi kuulua eri moduuleihin, jos se toteuttaa eri säännön.
- Jos yhteensopivuussovitin tarvitaan, pidä se sen rajapinnan lähellä, jonka vanhaa muotoa se lukee. Kirjaa yhteensopivuuden syy ja ehto sovittimen poistolle.
- Lisää testi, kun nykyinen sarja ei kata konkreettista regressiota. Käytä ominaisuuden normaalia käynnistys- tai kutsupolkua. Tarkista tallennuksen muutoksissa myös vanha data ja keskeytyksen jälkeinen tila.

## Ennen luovutusta

Rust-käännös käyttää SQLitea staattisesti. Asenna Rust-kohteeseen sopiva C-kääntäjä ja varmista, että se löytyy PATHista. Windowsin GNU-kohteella tarvitaan MinGW-w64:n GCC. MSVC-kohteella käytä Visual C++ Build Tools -ympäristöä.

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
python tests/local_model_smoke.py
python tests/legacy_review_smoke.py
```

Paikallismallin Windows-savukoe käyttää Pythonia testipalvelimena. Se tarkistaa Rustin release-binäärin suoratoiston, keskustelun jatkumisen, virhevastauksen, suuren tiedoston lukemisen, muokkaamisen ja palautuksen, komentojen eston sekä vanhan SQLite-arkiston lukemisen. Se ei kerro oikean mallin laadusta.

Oikean mallin laadun mittaa `tests/local_benchmark.py`. Se ajaa samat kysymykset, koodaustehtävät ja kahden istunnon tehtävät kuin Claude Coden vertailut, ilman karttaa (`SIECODE_NO_MAP=1`) ja kartan kanssa, ja tarkistaa tulokset piilotetuilla testeillä. Malli on SIECoden tallentamien asetusten mukainen, ja skripti käynnistää sen komennolla `siecode model`. Silmukkavahti pysäyttää ajon, joka saa saman virheen kahdeksasti tai ylittää 120 kutsua tai 20 minuuttia. Saman kutsun toistoa se ei laske, koska edistymisrivi näyttää vain tiedoston: saman tiedoston eri rivien luku näyttäisi toistolta. Pysäytetty ajo lasketaan epäonnistuneeksi syineen. Agentilla on oma vahtinsa (ks. arkkitehtuuri), joten vertailun vahti pysäyttää vain sen ohi päässeet ajot. Samat Claude Coden vertailut voi ajaa paikallista mallia vasten: aseta `ANTHROPIC_BASE_URL` llama-serverin osoitteeseen, anna mallin nimi ja ajo kerrallaan (`BENCH_WORKERS=1`). Näin sama malli mitataan kahdella agentilla. Vertailujen kopiot jakavat yhden Cargo-käännöskansion, joten tarkistus päivittää kopion lähdetiedostojen ajat ennen testejä. Muuten Cargo voisi käyttää toisen kopion testibinääriä.

Älä kutsu eguin `Context`- tai `Response`-metodeja `data_mut`-, `memory_mut`- tai `input`-sulkeumien sisällä. Kontekstin lukko jumittaa silloin ikkunan.

Tarkista muutettuun ominaisuuteen kuuluva käyttötapaus Windowsissa. Agentin käynnistystesti voi varmistaa ohjelmapolun ja argumentit testiprosessilla. Todellinen keskustelun jatkaminen, lupakehote ja keskeytys tarkistetaan kyseisen agentin omalla CLI:llä. Katso siirron hyväksymisnäytöt [siirtotaulukosta](migration.md). Kerro tuloksissa, mitä ajoit ja mikä jäi varmistamatta.
