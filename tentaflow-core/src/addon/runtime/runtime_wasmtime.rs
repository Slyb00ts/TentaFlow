// =============================================================================
// Plik: addon/runtime/runtime_wasmtime.rs
// Opis: Backend Wasmtime - uzyty na Desktop i Router (nie-mobilne platformy).
//       Eksportuje ujednolicone type aliasy i funkcje do operacji na WASM.
// =============================================================================

use anyhow::Result;
use tracing::{info, warn};
use wasmtime::{Config, OptLevel};

use crate::addon::{AddonState, DEFAULT_FUEL_LIMIT, DEFAULT_MEMORY_LIMIT_BYTES};

// =============================================================================
// Type aliasy - ujednolicone nazwy dla obu backendow
// =============================================================================

pub type WasmEngine = wasmtime::Engine;
pub type WasmModule = wasmtime::Module;
pub type WasmStore<T> = wasmtime::Store<T>;
pub type WasmLinker<T> = wasmtime::Linker<T>;
pub type WasmInstance = wasmtime::Instance;
pub type WasmCaller<'a, T> = wasmtime::Caller<'a, T>;
pub type WasmMemory = wasmtime::Memory;

// =============================================================================
// Re-eksporty traitow potrzebnych w host functions
// =============================================================================

pub use wasmtime::AsContext;
pub use wasmtime::AsContextMut;

// =============================================================================
// Konfiguracja silnika Wasmtime
// =============================================================================

/// Tworzy skonfigurowany silnik Wasmtime z fuel metering, epoch interruption
/// i limitami pamieci
pub fn create_engine() -> Result<WasmEngine> {
    let mut config = Config::new();

    // Fuel metering - kazda instrukcja WASM zuzywa paliwo,
    // pozwala na ograniczanie czasu wykonania
    config.consume_fuel(true);

    // Epoch interruption - pozwala na przerywanie dlugotrwalych operacji
    // z innego watku (np. timeout)
    config.epoch_interruption(true);

    // Optymalizacje kompilacji
    config.cranelift_opt_level(OptLevel::Speed);

    // Wlacz cache kompilacji (przyspieszenie ponownych uruchomien)
    config.cranelift_nan_canonicalization(false);

    // Wielowatkowosc - kompilacja rownolega
    config.parallel_compilation(true);

    // Limit pamieci WASM - ogranicza rezerwacje pamieci per instancja
    config.memory_reservation(DEFAULT_MEMORY_LIMIT_BYTES as u64);
    config.memory_reservation_for_growth(0);

    // WASM stack - wasmtime default = 512 KB. Za malo dla addonow ktore
    // buduja glebokie drzewa `serde_json::Value` (kazdy zagniezdzony Object
    // dodaje stack frame). Zaobserwowane trap'y w TentaVision::on_start gdy
    // pre-renderowane 11 paneli (kazdy z Card→Stack→Grid→Card→...).
    //
    // Wasmtime wymaga `max_wasm_stack <= async_stack_size`. Default
    // async_stack_size = 2 MB, wiec ustawiamy oba: async = 8 MB (gosc rust
    // dostaje pelen budget), max_wasm = 6 MB (zostawiamy 2 MB margines na
    // ramki async runtime'u). Jesli kiedys addony beda potrzebowac wiecej,
    // podbij oba symetrycznie.
    // Wasmtime 44 validates max_wasm_stack <= async_stack_size on Engine
    // creation. Both calls must succeed (panic if feature missing).
    config.async_stack_size(16 * 1024 * 1024);
    config.max_wasm_stack(4 * 1024 * 1024);
    info!("stack config: async_stack=16MB, max_wasm_stack=4MB");

    let engine = WasmEngine::new(&config)
        .map_err(|e| anyhow::anyhow!("Nie udało się utworzyć silnika Wasmtime: {e}"))?;

    // Steady epoch ticker: one detached thread advances the epoch every
    // EPOCH_TICK_MS, so every call sets its OWN relative deadline
    // (`set_epoch_deadline(ticks)`) and traps only after its own time - no
    // thread per call bumping the epoch once and trapping every instance with
    // an earlier deadline. The ticker lives until the process ends (the
    // engine clone keeps it alive on purpose: one engine, one ticker).
    let ticker_engine = engine.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("wasm-epoch-ticker".to_string())
        .spawn(move || {
            let mut schedule = EpochSchedule::new(std::time::Instant::now());
            loop {
                if let Some(wait) = schedule
                    .next_tick()
                    .checked_duration_since(std::time::Instant::now())
                {
                    std::thread::sleep(wait);
                }
                for _ in 0..schedule.advance(std::time::Instant::now()) {
                    ticker_engine.increment_epoch();
                }
            }
        })
    {
        warn!("epoch ticker did not start: {e} - WASM call deadlines are inactive");
    }

    info!(
        "Silnik Wasmtime utworzony (fuel metering + epoch interruption, ticker {EPOCH_TICK_MS}ms)"
    );

    Ok(engine)
}

/// Ticks the epoch ticker may emit at one wake-up to catch up with the wall
/// clock. A sleep overshoots by a few ms (~40% of a period on a loaded
/// macOS), and catching that up keeps a 2 s deadline at ~2.0 s instead of
/// the ~2.9 s that counting sleeps gave. A longer gap is a stall (a
/// suspended process, a starved thread): replaying it would trap every
/// in-flight call at once, so the time beyond this is dropped instead.
const EPOCH_MAX_CATCH_UP_TICKS: u64 = 5;

/// Wall-clock schedule of the epoch ticker: the ticks due by `now` since an
/// anchor, at most [`EPOCH_MAX_CATCH_UP_TICKS`] per wake-up.
struct EpochSchedule {
    anchor: std::time::Instant,
    ticks: u64,
}

impl EpochSchedule {
    fn new(anchor: std::time::Instant) -> Self {
        Self { anchor, ticks: 0 }
    }

    fn period() -> std::time::Duration {
        std::time::Duration::from_millis(EPOCH_TICK_MS)
    }

    /// When the next tick is due.
    fn next_tick(&self) -> std::time::Instant {
        self.anchor + Self::period() * (self.ticks + 1) as u32
    }

    /// Ticks to emit at `now`. After a stall the anchor moves forward, so the
    /// periods the stall swallowed are never emitted later either.
    fn advance(&mut self, now: std::time::Instant) -> u64 {
        let elapsed = now.saturating_duration_since(self.anchor);
        let due = (elapsed.as_millis() / u128::from(EPOCH_TICK_MS)) as u64;
        let behind = due.saturating_sub(self.ticks);
        if behind > EPOCH_MAX_CATCH_UP_TICKS {
            let skipped = behind - EPOCH_MAX_CATCH_UP_TICKS;
            self.anchor += Self::period() * skipped as u32;
        }
        let emit = behind.min(EPOCH_MAX_CATCH_UP_TICKS);
        self.ticks += emit;
        emit
    }
}

/// Rozdzielczosc steady epoch tickera (ms). Per-call deadline jest zaokraglany
/// w gore do wielokrotnosci tej wartosci, wiec to dolna granica precyzji timeoutu.
pub const EPOCH_TICK_MS: u64 = 10;

/// Przelicza timeout w ms na liczbe ticków epoki (delta dla `set_epoch_deadline`),
/// zaokraglajac w gore, min 1 - deadline 0 trapilby natychmiast.
pub fn epoch_ticks_for_timeout(timeout_ms: u64) -> u64 {
    timeout_ms.div_ceil(EPOCH_TICK_MS).max(1)
}

/// Ustawia per-call deadline epoki na store. `Some(ms)` → store wytrapuje po
/// ~ms (liczone od teraz, niezaleznie od innych instancji). `None` → "nigdy"
/// (dlugozyjace instancje nie sa trapowane gdy nie maja wlasnego limitu).
pub fn set_call_epoch_deadline(store: &mut WasmStore<AddonState>, timeout_ms: Option<u64>) {
    match timeout_ms {
        Some(ms) => store.set_epoch_deadline(epoch_ticks_for_timeout(ms)),
        None => store.set_epoch_deadline(u64::MAX / 4),
    }
}

/// Arms a call that another thread may cut off: at every epoch tick the
/// store checks `interrupt` and the wall-clock deadline (`timeout_ms` from
/// now, `None` = none), so either stops the guest within about one tick
/// (`EPOCH_TICK_MS`) with the same trap as [`set_call_epoch_deadline`].
/// [`clear_call_epoch_deadline`] disarms it.
pub fn set_call_interrupt(
    store: &mut WasmStore<AddonState>,
    interrupt: crate::addon::CallInterrupt,
    timeout_ms: Option<u64>,
) {
    let until = timeout_ms
        .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms));
    store.epoch_deadline_callback(move |_| {
        if interrupt.is_raised() || until.is_some_and(|u| std::time::Instant::now() >= u) {
            Ok(wasmtime::UpdateDeadline::Interrupt)
        } else {
            Ok(wasmtime::UpdateDeadline::Continue(1))
        }
    });
    store.set_epoch_deadline(1);
}

/// Error a guest call returns (`TypedFunc::call`).
pub type WasmError = wasmtime::Error;

/// Whether a guest call stopped because its epoch deadline passed. Only a
/// running guest is interrupted: a host function the guest called keeps
/// running and the trap fires at the guest's next check after it returns.
pub fn is_deadline_trap(error: &WasmError) -> bool {
    matches!(
        error.downcast_ref::<wasmtime::Trap>(),
        Some(wasmtime::Trap::Interrupt)
    )
}

/// Czysci per-call deadline (po zakonczeniu wywolania) - store wraca do "nigdy",
/// wiec moze byc bezpiecznie reuzyty / oddany do puli bez ryzyka trapu.
pub fn clear_call_epoch_deadline(store: &mut WasmStore<AddonState>) {
    // Drops a `set_call_interrupt` callback: an interrupt raised after the
    // call must not reach the worker's next call.
    store.epoch_deadline_trap();
    store.set_epoch_deadline(u64::MAX / 4);
}

// =============================================================================
// Kompilacja modulow WASM
// =============================================================================

/// Kompiluje bajty WASM do modulu Wasmtime z walidacja
pub fn compile_module(engine: &WasmEngine, wasm_bytes: &[u8]) -> Result<WasmModule> {
    let module = WasmModule::new(engine, wasm_bytes)
        .map_err(|e| anyhow::anyhow!("Nie udało się skompilować modułu WASM: {e}"))?;

    info!(
        "Modul WASM skompilowany ({} bajtow, {} eksportow)",
        wasm_bytes.len(),
        module.exports().count()
    );

    Ok(module)
}

// =============================================================================
// Guest WASI context
// =============================================================================

/// WASI context of an addon instance whose stderr goes to the log. A Rust
/// guest prints its panic message there right before the `unreachable` trap;
/// with WASI's default sink that text was lost and a failed call showed only
/// a backtrace of unnamed functions.
pub fn guest_wasi(addon_id: &str) -> wasmtime_wasi::p1::WasiP1Ctx {
    wasmtime_wasi::WasiCtxBuilder::new()
        .stderr(GuestStderr {
            addon_id: addon_id.into(),
            pending: Default::default(),
        })
        .build_p1()
}

/// Longest stderr line logged; the rest of a longer line is dropped.
const GUEST_STDERR_LINE_MAX: usize = 1024;

/// Line-buffered guest stderr. Clones share the buffer, since WASI asks for a
/// fresh stream handle per use.
#[derive(Clone)]
struct GuestStderr {
    addon_id: std::sync::Arc<str>,
    pending: std::sync::Arc<parking_lot::Mutex<Vec<u8>>>,
}

impl GuestStderr {
    fn push(&self, bytes: &[u8]) {
        let mut pending = self.pending.lock();
        for &b in bytes {
            if b == b'\n' {
                self.emit(&pending);
                pending.clear();
            } else if pending.len() < GUEST_STDERR_LINE_MAX {
                pending.push(b);
            }
        }
    }

    fn emit(&self, line: &[u8]) {
        let text = String::from_utf8_lossy(line);
        let text = text.trim_end();
        if !text.is_empty() {
            warn!(addon = %self.addon_id, "guest stderr: {text}");
        }
    }
}

impl wasmtime_wasi::cli::IsTerminal for GuestStderr {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl wasmtime_wasi::cli::StdoutStream for GuestStderr {
    fn p2_stream(&self) -> Box<dyn wasmtime_wasi::p2::OutputStream> {
        Box::new(self.clone())
    }
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(self.clone())
    }
}

impl wasmtime_wasi::p2::OutputStream for GuestStderr {
    fn write(&mut self, bytes: bytes::Bytes) -> wasmtime_wasi::p2::StreamResult<()> {
        self.push(&bytes);
        Ok(())
    }
    fn flush(&mut self) -> wasmtime_wasi::p2::StreamResult<()> {
        Ok(())
    }
    fn check_write(&mut self) -> wasmtime_wasi::p2::StreamResult<usize> {
        Ok(64 * 1024)
    }
}

#[wasmtime_wasi::async_trait]
impl wasmtime_wasi::p2::Pollable for GuestStderr {
    async fn ready(&mut self) {}
}

impl tokio::io::AsyncWrite for GuestStderr {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.push(buf);
        std::task::Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

// =============================================================================
// Tworzenie Store z limiterami
// =============================================================================

/// Tworzy nowy Store z limitem paliwa i limiterem pamieci.
/// Epoch deadline domyslnie `u64::MAX` - store nigdy nie wytrapuje przez
/// global increment_epoch. Per-call (invoke_block, call_tick_static) ustawia
/// unikalny N przed wywolaniem WASM i watchdog inkrementuje counter do tego
/// konkretnego N. Po call deadline jest przywracany na u64::MAX, dzieki czemu
/// dlugo zyjace instancje (start_addon → on_event handler) nie sa trapowane
/// gdy inny addon ma odpalony watchdog.
pub fn create_store(engine: &WasmEngine, state: AddonState) -> Result<WasmStore<AddonState>> {
    let mut store = WasmStore::new(engine, state);

    store
        .set_fuel(DEFAULT_FUEL_LIMIT)
        .map_err(|e| anyhow::anyhow!("Nie udało się ustawić paliwa: {e}"))?;

    // UWAGA: set_epoch_deadline przyjmuje DELTA od current_epoch (wasmtime
    // wewnetrznie robi `current_epoch + delta`). Wartosc u64::MAX powoduje
    // overflow (panic). Uzywamy u64::MAX / 4 - bezpieczna delta ktora nigdy
    // nie zostanie osiagnieta przez normalne incrementy, ale tez nie
    // przepelnia gdy wasmtime dodaje do current_epoch.
    store.set_epoch_deadline(u64::MAX / 4);

    info!(
        "Store Wasmtime utworzony (fuel={}, memory_limit={}MB, epoch_delta=u64::MAX/4)",
        DEFAULT_FUEL_LIMIT,
        DEFAULT_MEMORY_LIMIT_BYTES / (1024 * 1024)
    );

    Ok(store)
}

/// Doladowuje paliwo w istniejacym store (np. po wznowieniu operacji)
pub fn refuel_store(store: &mut WasmStore<AddonState>, fuel: u64) -> Result<()> {
    store
        .set_fuel(fuel)
        .map_err(|e| anyhow::anyhow!("Nie udało się doładować paliwa: {e}"))?;
    Ok(())
}

/// Sprawdza ile paliwa pozostalo w store
pub fn remaining_fuel(store: &WasmStore<AddonState>) -> Result<u64> {
    store
        .get_fuel()
        .map_err(|e| anyhow::anyhow!("Nie udało się odczytać poziomu paliwa: {e}"))
}

// =============================================================================
// Pomocnicze funkcje - dostep do pamieci WASM
// =============================================================================

/// Pobiera obiekt memory z instancji WASM przez Caller
pub fn get_memory(caller: &mut WasmCaller<'_, AddonState>) -> Option<WasmMemory> {
    caller.get_export("memory")?.into_memory()
}

/// Zwraca slice danych z pamieci guest (immutable)
pub fn memory_data<'a, T: 'static>(
    memory: &WasmMemory,
    store: &'a impl AsContext<Data = T>,
) -> &'a [u8] {
    memory.data(store)
}

/// Zwraca mutowalny slice danych z pamieci guest
pub fn memory_data_mut<'a, T: 'static>(
    memory: &WasmMemory,
    store: &'a mut impl AsContextMut<Data = T>,
) -> &'a mut [u8] {
    memory.data_mut(store)
}

/// Creates a new linker with WASI preview1 wired in.
///
/// Addons compiled to `wasm32-wasip1` automatically import
/// `wasi_snapshot_preview1` (environ_get, fd_write, proc_exit, random_get)
/// through the Rust stdlib (panic handler, allocator init, getrandom).
/// `wasmtime_wasi::p1::add_to_linker_sync` provides those imports backed by
/// the per-instance `WasiP1Ctx` stored in `AddonState.wasi`.
pub fn create_linker(engine: &WasmEngine) -> WasmLinker<AddonState> {
    let mut linker = WasmLinker::new(engine);
    wasmtime_wasi::p1::add_to_linker_sync(&mut linker, |s: &mut AddonState| &mut s.wasi)
        .expect("wire WASI preview1 to wasmtime linker");
    linker
}

/// Instancjacja modulu WASM w podanym store
pub fn instantiate(
    linker: &WasmLinker<AddonState>,
    store: &mut WasmStore<AddonState>,
    module: &WasmModule,
) -> Result<WasmInstance> {
    linker
        .instantiate(store, module)
        .map_err(|e| anyhow::anyhow!("Nie udało się utworzyć instancji WASM: {e}"))
}

/// Instantiates a module whose imports did not link, with every import this
/// node does not define replaced by a trap, so its wire revision can still be
/// read. An import defined here with another signature still fails.
pub fn instantiate_with_trap_imports(
    linker: &WasmLinker<AddonState>,
    store: &mut WasmStore<AddonState>,
    module: &WasmModule,
) -> Result<WasmInstance> {
    let mut probe = linker.clone();
    probe
        .define_unknown_imports_as_traps(module)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    probe
        .instantiate(store, module)
        .map_err(|e| anyhow::anyhow!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Wakes that overshoot every sleep by 40% still emit one tick per
    /// period of wall time: a 2 s deadline (200 ticks) passes at ~2.0 s.
    #[test]
    fn overshooting_sleeps_keep_the_wall_clock_rate() {
        let start = Instant::now();
        let mut schedule = EpochSchedule::new(start);
        let mut now = start;
        let mut ticks = 0;
        while ticks < 200 {
            let target = schedule.next_tick();
            now = target.max(now) + ms(EPOCH_TICK_MS * 4 / 10);
            ticks += schedule.advance(now);
        }
        let took = now - start;
        assert!(
            took >= ms(2000) && took < ms(2020),
            "200 ticks after {took:?}"
        );
    }

    /// A stall is not replayed: the wake-up after it emits at most the
    /// catch-up cap, and the ticker then goes on one tick per period.
    #[test]
    fn a_stall_emits_at_most_the_catch_up_cap() {
        let start = Instant::now();
        let mut schedule = EpochSchedule::new(start);
        assert_eq!(schedule.advance(start + ms(10)), 1);
        let after_stall = start + ms(5_010);
        assert_eq!(schedule.advance(after_stall), EPOCH_MAX_CATCH_UP_TICKS);
        assert_eq!(schedule.next_tick(), after_stall + ms(EPOCH_TICK_MS));
        assert_eq!(schedule.advance(after_stall + ms(EPOCH_TICK_MS)), 1);
        assert_eq!(schedule.advance(after_stall + ms(EPOCH_TICK_MS)), 0);
    }
}
