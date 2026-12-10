# TentaNas test VM

## TentaNas - prywatna VM do testów operacyjnych

- A2.1: helper 0.9 i `elastic_namespace.rs` tworzą prywatne schema 2, zachowując publiczne schema 1 bez migracji/adopcji. Kotwica boot/PID/start/ns/binarka/SHA/FUSE; child zapisuje zamiar przed publikacją i kończy po ACK, parent tylko odczytuje journal. Wszystkie prywatne operacje sprawdzają namespace i hostową publikację, bez fallbacku; Restore bez mkfs, żywa kotwica może ponownie eksportować ten sam FUSE na pusty cel. Nie zamyka to A2/E2-09/movera, service-inhibit, crash, mmap ani restartu core/cgroup; szczegóły w README infrastruktury A2.1.
- `guest_writer_gate_probe.py` mierzy A0 dla service-mode movera na małych plikach OS, bez formatowania dodatkowych dysków, transferu i unlink. Local: bypass potwierdzony, umount busy 16 jest odmową, nie sukcesem odmontowania. Global: held FD daje remount EBUSY; po close/unmap remount 0, wszystkie cztery tryby otwarcia trzech aliasów EROFS 30 przy superblock/statvfs RO. Direct backing write pozostaje możliwy, mmap ENODEV oznacza nieprzetestowany wariant. Pełne A0/E2-09 otwarte: następnie izolacja direct branch przed copy/unlink. Raw mountinfo rodzica/aktorów i tożsamości są utrwalane przed syscall; brak dowodu blokuje komendę. Python 3.13+ / `trackfd=False`, prywatny journal/lock. Szczegóły: `tests/infra/tentanas-vm/README.md`, sekcja sondy A0.
- A1 `guest_branch_isolation_probe.py` / `test_guest_branch_isolation_probe.py`: prywatne branche na tmpfs ≤8 MiB i publikacja tylko FUSE. 14/14 tras direct/proc UID 1000 i userns odmówiło (open→setns, nie dowód samego syscalła setns); po held EBUSY global RO wszystkie otwarcia dają EROFS, root worker nadal zapisuje. Przyjęty zakres dotyczy tylko private-tmpfs/FUSE. Przypięty mergerfs celowo zachowany utrzymuje prywatny tmpfs, raw/pending trwałe. Mmap ENODEV nieprzetestowane; tmpfs volatile, bez crash/recovery, mkfs, copy/unlink i zmian produktu. Nie jest to odbiór całego E2-09 ani produkcyjnej architektury; brak retry/unmount/cleanup. Szczegóły w README infrastruktury.
- `guest_cache_probe.py` to zamknięta sonda E2-03: preflight → nc → race → enospc, logiczny cache=data1 32 GiB/data=parity 40 GiB. Piny binarek i root-owned fixture, dokładne seriale/FS/mounty/opcje, trwały pending, ten sam boot oraz inode locka EX/NB odmawiają podmian i ponowień. Operator zapewnia 64 GiB wolnego hosta; sonda pilnuje 2 GiB OS i limitu fillera 32 GiB/20 minut. Zmierzona policy: poniżej 20 GiB wolnego bez obiektów odmowa EROFS zanim dojdzie do fizycznego zapisu; fizyczny filler/held write kończy się tylko ENOSPC/28; NC wyklucza automatyczny spill, a nierozstrzygnięty append bez errno nie staje się sukcesem relokacji. Ścieżkowy getattr/newest sprawia, że rozmiar/inode fstat unii są obserwacją; dowód zapisu opiera się na backing device/inode, rozmiarze, SHA i markerze - direct FD pozostaje ścisły. To trzy bazowe pomiary E2-03, nie produkcyjny cache/mover, inne warianty polityk ani przyjęta architektura E2-09; testy lokalne nie dowodzą FUSE ani produkcyjnego movera. Brak retry/reset/cleanup; podstawa źródłowa w README stanowiska.
- Sonda E2-03 traktuje XFS `allocated` jako obserwację: odzyskanie spekulacyjnej prealokacji EOF nie zmienia dowodu treści.
- Wersjonowany `readonly-elastic-audit.py` wymaga prywatnego kontraktu stanowiska i SHA bajtów: seed/create/postcreate rozdzielają bootstrap, tworzenie i zatwierdzoną specyfikację. Odczyt candidate wskazuje dokładnie jeden journal po osobnym powiązaniu job/array/operation; nie oznacza Ready ani nie aktualizuje zaufanego kontraktu. Pełny audyt porównuje spec/owner, rzeczywiste UUID/FS, mounty, config i opcje mergerfs.
- `tests/infra/tentanas-vm/guest_e2_snapraid.py` zachowuje zamknięte fazy preflight/corpus/protect/verify bez Create/mkfs. Bieżący odbiór UI wybiera wyłącznie preflight/corpus/verify, nie CLI protect. Korpus wymaga osobnego przypiętego checkpointu pustej macierzy i tworzy trwały manifest losowych danych SHA/bytes/inode/device/mtime_ns; pending blokuje retry. Verify jest odczytem corpus_only również po legalnym restarcie, nie dowodem Sync/Scrub ani niezmienności content. Receipt/logi i baseline po ostatniej operacji trzeba odebrać osobno.
- `tests/infra/tentanas-vm/vm.py` jest jednym kontrolerem Python3 bez shell=True:
  create/start/status/ssh/inventory/stop oraz bootstrap-packages/install-packages.
  Nie jest częścią core ani produkcyjnym hypervisorem. Szczegóły i komendy opisuje lokalny README.
- `create --profile e2` wybiera OS12/data32/data32/parity40/cache1/spare40 GiB;
  domyślny `storage` zachowuje małe dyski, a manifest musi odpowiadać dokładnej mapie.
  Tylko E2 zapisuje losowy port API: loopback → guest8090, bez SSH forwarding.
  Pythonowe `storage` i `detach-data2` odmawiają E2 przed SSH i zapisem intentu.
- `create --profile block` ma wyłącznie dysk OS12 (bez ról danych i portu API) i służy
  pomiarom jądra w gościu: LIO + open-iscsi oraz nvmet + nvme-cli na 127.0.0.1, LUN-y
  z plików loop w `/var/tmp`, nigdy z dysków VM. Pakiety to dokładnie `open-iscsi nvme-cli`
  (nigdy `targetcli`); `iscsid.socket`/`iscsid.service`/`open-iscsi.service` i reguły udev
  open-iscsi są maskowane przed instalacją, alias `iscsi.service` musi być masked/not-found,
  a sonda wymaga braku iscsid, sesji, kontrolerów NVMe i modułów `target_core_mod`/`nvmet`.
  `storage`/`detach-data2` odmawiają block. Pozostawione urządzenia loop/iSCSI/NVMe łamią
  następne inventory - skrypt pomiarowy sprząta po sobie.
- Każde create zakłada nowy runtime mode 700 przez mktemp w `/mnt/d/repos`, poza Git.
  Wszystkie obrazy QCOW2, klucze, seed, QMP i stan procesu pozostają w nim.
  Nie dodawać hostowych dysków, backing/external data file, hostfs/passthrough,
  host sudo ani automatycznego kasowania runtime. Nowe role identyfikuje się
  serialem i UUID VM, nie przypuszczeniem, że `/dev/vdb` zawsze jest danymi.
- Obraz Debian 13 generic ma datowany URL i pin SHA512 w kontrolerze: oficjalny
  HTTPS również po przekierowaniu, bez deklaracji nieistniejącego podpisu PGP.
  Suma musi być sprawdzona przed qemu-img i bootem. Profil jest jawny:
  `q35,accel=kvm,smm=off`, bez automatycznego fallbacku. Nie służy testom SMM
  ani pomiarom wydajności sprzętowego NAS.
- SSH od pierwszego kontaktu sprawdza wygenerowany przed bootem klucz hosta
  z prywatnego seed/known_hosts. Hasła i root SSH są wyłączone; NOPASSWD
  dotyczy tylko konta gościa. Domyślna sieć ma `restrict=on,ipv6=off` oraz
  forwarding `127.0.0.1:port → guest:22` (E2 również API); nie ma dostępu guest do hosta/LAN.
- Sterowanie procesem sprawdza PID/starttime/argv/właściciela i UUID QMP.
  Stop używa powerdown, nie kill/pkill; timeout pozostawia stan do diagnostyki.
  `reset` jest twardym resetem gościa przez QMP `system_reset`, nie czystym wyłączeniem: gość traci
  RAM i zapisy, których nie zrzucił, a te, które dotarły do dysku wirtualnego, przeżywają, bo proces
  QEMU żyje dalej. `blockstats` czyta liczniki flush, `fault` uzbraja błędy odczytu dysku cache przez
  blkdebug (tylko profil e2-cache, VM zatrzymana, sektor w zapisanych danych, konfiguracja przypięta
  SHA wewnątrz sprawdzanego argv, historia usterek nieusuwalna). Blokada runtime jest dzielona:
  `ssh`, `status`, `blockstats` i `reset` biorą współdzieloną, pozostałe wyłączną; monitor QMP ma
  własną blokadę na `qemu.pid`, więc dwa polecenia QMP nigdy nie idą równolegle.
- `powercut` uzbraja filtr `blklogwrites` nad dyskiem cache, żeby dowód mógł zgubić dokładnie te
  zapisy, których gość nie zrzucił (`reset` zachowuje wszystko, co dotarło do dysku wirtualnego, bo
  proces QEMU żyje). Granicą cięcia jest **zapisany znacznik**, nie pomiar: `blockstats
  --record-cut-mark` to jedyny wyjątek od zasady „polecenia współdzielone nic nie zapisują" i
  dopisuje go do `powercut-marks.jsonl` pod własną blokadą; pierwszy wiersz dla danego cięcia jest
  rozstrzygający. Odtworzenie obrazu robi wyłącznie `c2_replay.py --apply`, które najpierw dopisuje
  wpis do `powercut-replays.jsonl`, i to **ten dziennik**, a nie suma obrazu, decyduje, czy
  porzucenie cięcia unieważnia przypadek. Sumy obrazu zostają jako dowód do porównania ręcznego,
  bo po prawdziwym cięciu obraz nigdy nie zgadza się z przypiętym przy uzbrojeniu.
  Start potwierdza QEMU, nie zakończenie cloud-init. Osobno sprawdzać SSH,
  cloud-init i inwentarz; dopiero stop/start z niezmienionym znacznikiem OS
  i innym boot_id dowodzi trwałości systemowego obrazu.
- Inventory V01 jest sondą pustego stanowiska: dokładne seriale/rozmiary profilu
  (sześć dla storage/E2, sam OS dla block),
  root tylko na OS, cache jako NVMe, pozostałe role jako virtio oraz brak
  partycji/FS/mountów na pięciu nośnikach testowych. Nie zastępuje przyszłego
  preflight sformatowanej macierzy.
- `guest_packages.py` rozdziela pobranie od instalacji zestawu pakietów profilu (pięć
  narzędzi storage; dla block `open-iscsi nvme-cli`)
  z zależnościami. Bootstrap zachowuje oryginalne źródła i stan apt, używa tylko
  oficjalnych HTTPS Debian trixie/updates/security main i weryfikacji podpisów.
  Jawny tymczasowy profil `bootstrap` otwiera ogólny egress, nie tylko apt;
  finally zamyka go po sukcesie, błędzie i obsłużonym SIGINT/SIGTERM.
  SIGKILL/awaria hosta pozostają granicą wymagającą diagnostyki. Nie dodawać
  hostowego proxy ani dodatkowych forwardingów.
- Pobrane archiwa, maintainer scripts i automatyka wymagają osobnego przeglądu.
  Instalacja pozostaje restricted, porównuje SHA256 całego cache i używa
  `--no-download`. Maski timerów/usług, brak aktywnego cron i blokady NVMe udev
  są sprawdzane ponownie przed instalacją oraz gotowością; szablonów systemd
  nie sprawdza się przez niepoprawne `is-active foo@.service`, tylko instancje.
  Zastane maski apt są zachowywane. Odmowa przygotowania przy już izolowanej VM
  nie restartuje gościa ani nie przerywa legalnej pracy apt.
- Awaryjne QMP quit istnieje wyłącznie w cleanup bootstrapu po nieudanym
  powerdown: pełna ponowna tożsamość i potwierdzenie zakończenia procesu.
  Nawet po odzyskaniu izolacji taki przebieg pozostaje błędem, bez gotowości.
  Zwykły stop nadal nie stosuje quit. Receipt downloaded/installed/ready to
  odrębne stany; nie ponawiać przygotowania przez kasowanie journala.
- Root gościa sprawdza DMI, ale sonda SnapRAID status zrzuca grupy/GID/UID
  do konta tentanas i używa nowego prywatnego katalogu na OS, nie macierzy.
  Dopiero poprawna sonda, guardy automatyki i blokada TCP443 tego samego
  publicznego IP osiągalnego podczas download pozwalają zapisać root-owned
  mode600 `/var/lib/tentanas-vm-packages/<uuid>/ready.json` z network=restricted.
- `storage RUNTIME {preflight,prepare,exercise,verify,corruption}` przekazuje wyłącznie UUID,
  sześć ról z manifestu i zamkniętą fazę do `guest_storage.py` na stdin,
  z jednym cytowanym JSON argv przez istniejący ścisły SSH. Wymaga restricted
  oraz pełnej tożsamości procesu; lokalne oczekiwanie SSH ma limit 900 s,
  nie gwarancję zatrzymania zdalnej operacji/rollbacku. Po timeout rozpoznać
  stan gościa i journal, bez zakładania zakończenia czy kasowania journala.
  Nie wywołuje pustego inventory V01 po formatowaniu: guardy pakietów/automatyki/dysków/FS
  należą do gościa. Przygotowanie jest jednorazowe; verify nigdy nie jest fallbackiem do mkfs.
- Faza corruption ma jednorazowy journal: corruption.before zachowuje poprzedni
  baseline/boot_id, stage=corrupting blokuje verify, a pełny sukces aktualizuje
  istniejące baseline/boot_id i przywraca exercised. Verify zachowuje znaczenie
  kontroli ostatniego ukończonego checkpointu po jego restarcie, bez aliasu.
  Original.json pozostaje niezmienny, obecność corruption blokuje ponowienie;
  powtórzenie fazy i verify w tym samym boot odmawiają bez zmiany journala.
- `detach-data2` utrwala intent i hostowy operation_id przed wewnętrznym
  replacement-arm. Po zwykłym stop mierzy SHA starego QCOW2 i zapisuje zgodne
  intent/state.retirement/retired-data2.json; kończy stopped. Kolejny start
  i restart pomijają cały drive/device data2, zachowując manifest sześciu ról
  oraz wycofany obraz jako dowód poza gościem. Retirement jest zachowane także
  w lokalnych stanach start/recover_start przed kontrolą tożsamości procesu.
  Pending intent blokuje nowy start, pakiety, storage i SSH; tylko ważny, zgodny
  intent wraz ze stanem pozwala status i normalny stop pierwotnego procesu.
  Osierocony intent przed zapisem stanu oznacza pełną odmowę wymagającą diagnostyki.
  Nie ma resume ani automatycznego reattach.
  Publiczne replacement-preflight/prepare/recover oraz verify po odłączeniu
  otrzymują replacement_id tylko z pełnego rekordu hosta; gość wiąże je z journalem
  i fizycznym spare, nie zmieniając pierwotnego manifestu/configu logicznego d2.
  Inventory V01 i pakiety po odłączeniu odmawiają. To utrata dostępu gościa do
  nośnika, nie test elektroniki.
- V04a dodaje zamknięte enospc-preflight/enospc tylko dla detached/restricted,
  z replacement_id z rekordu hosta i guardem completed replacement po stronie
  gościa. Przed mutującym SSH host wymaga statvfs(runtime).f_bavail * f_frsize
  co najmniej 3 GiB; brak pomiaru odmawia. Zakres to istniejący nowy plik przypięty
  do data2/spare, zapis przez unię przy wolnym data1 i moveonenospc=false, nie
  create-policy, pełna unia, cache/mover ani parity ENOSPC. Przyjęty FUSE cache
  config to cache.files=libfuse (nie off), z wyłączonymi writeback, direct_io,
  kernel_cache i auto_cache oraz cache.statfs=0. Wczesna wersja guarda (`free<=2 MiB`)
  błędnie odrzucała przy `available=0` z powodu 16 MiB wewnętrznej rezerwy ext4;
  poprawiony guard wymaga `available==0` oraz bilansu
  `abs(before.free-after.free-allocated_bytes)<=2*chunk`, przy zachowaniu wszystkich
  guardów errno/inode/payload - bez parsera sysfs i bez stałej rezerwy 16 MiB.
  Cleanup usuwa tylko własny plik; journal pozostaje pending z cleaned=true, bez
  completed/retry aż do potwierdzonego przebiegu.
- Tożsamość FS/UUID całych dysków jest sondowana bez cache przez `blkid -p`,
  oddzielnie od seriali/topologii lsblk i podpisów wipefs. Opóźnione dane udev
  po mkfs nie mogą zastępować rzeczywistego pomiaru. Journal format_pending
  może oznaczać wykonany mkfs przy zerowym liczniku potwierdzonych formatów;
  nie usuwać go ani nie ponawiać prepare po częściowej fazie. Stanowisko i jego
  journal zachowuje się jako dowód, a nowy przebieg wymaga nowego pustego runtime.
- Pomiar statvfs unii dwóch niezależnych FS sumuje ich pojemności - nie przenosić
  wniosków z testu jednej gałęzi/katalogów na wspólnym FS na ten przypadek.
  Identyfikacja wersji SnapRAID/mergerfs musi iść przez zainstalowany dpkg + SHA
  binarki, nie przez własne `--version` narzędzia (w tym środowisku zwraca
  `vnone`/`vunknown`, nie wersję hosta).
- Zakres stanowiska ogółem: pomiary pustego bootstrapu, izolacji, cichej korupcji
  (wykryj → scrub → fix → zweryfikuj) i zimnej utraty pojedynczego dysku danych.
  Nie rozszerzać dowodów zebranych tu na utratę wielu dysków, cache/mover, ENOSPC
  całej unii czy pełne E2-09/produkcyjną architekturę. Wyniki poszczególnych
  przebiegów (VM, UUID, SHA, receipt) żyją w `tests/infra/tentanas-vm/README.md`
  i powiązanych raportach, nie w tym pliku.
