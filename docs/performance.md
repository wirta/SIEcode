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
