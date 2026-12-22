# Nazwy miast w polskich dokumentach

TentaFlow używa lokalnej listy `pl-cities.txt`, by rozpoznać nazwę miejscowości podaną samodzielnie lub jako nagłówek. Słownik nie wyklucza z ochrony nazwisk ani miejscowości będących częścią adresu. Oryginał dokumentu pozostaje na węźle.

Źródłem jest Główny Urząd Statystyczny, [Bank Danych Lokalnych, zestawienie jednostek poziomu gminnego](https://bdl.stat.gov.pl/api/v1/units?level=6&format=json&page-size=100&page=0). Odpowiedzi API wygenerowano i pobrano 22 grudnia 2026 r. około 02:04 UTC. Poszczególne rekordy tego zestawienia nie podają odrębnej daty stworzenia nazwy. Zobacz [rodzaje jednostek](https://bdl.stat.gov.pl/BDL/metadane/teryt/rodzaj) i [zasady ponownego wykorzystywania informacji GUS](https://bip.stat.gov.pl/kontakt/ponowne-wykorzystywanie-informacji-sektora-publicznego/).

Plik stanowi opracowanie danych GUS. Z 4198 pozycji z 42 kolejnych stron wybrano rodzaje 1 i 4. Pominięto wpisy z końcowym „do RRRR”, usunięto oznaczenia „ - miasto”, początkowe „M.st.” i końcowe „od RRRR”. Po usunięciu powtórzeń pozostały 1022 nazwy w pisowni źródłowej, posortowane według punktów kodowych Unicode i zapisane w UTF-8 z końcami wierszy LF. SHA-256 pliku wynosi `1a96829146150667d8b212080f1f7188843dc437d9ce8d8e636474d47e369fd7`. Wykaz jest pomocą do rozpoznawania nazw i nie określa aktualnego statusu administracyjnego miejscowości.
