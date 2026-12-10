// ============ File: services/ports.rs - runtime TCP port allocator for deployed services ============

use anyhow::{anyhow, Result};
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::sync::Mutex;

/// Allocates TCP ports inside a configured range, skipping ports already
/// bound by other processes. Allocated ports are tracked until released.
pub struct PortAllocator {
    range: (u16, u16),
    inner: Mutex<Inner>,
}

struct Inner {
    cursor: u16,
    leased: HashSet<u16>,
    excluded: HashSet<u16>,
}

impl PortAllocator {
    /// Builds a fresh allocator. `range` is inclusive on both ends; `excluded`
    /// is a set of ports the caller wants to reserve (e.g. dashboard).
    pub fn new(range: (u16, u16), excluded: HashSet<u16>) -> Result<Self> {
        let (lo, hi) = range;
        if lo == 0 || hi == 0 || lo > hi {
            return Err(anyhow!("invalid port range: {}..={}", lo, hi));
        }
        Ok(Self {
            range,
            inner: Mutex::new(Inner {
                cursor: lo,
                leased: HashSet::new(),
                excluded,
            }),
        })
    }

    /// Acquires a single free port. Skips ports already bound by other
    /// processes (probed via `TcpListener::bind` on 127.0.0.1) and ports
    /// previously leased or explicitly excluded. Returns an error if the
    /// entire range is exhausted.
    pub fn acquire(&self) -> Result<u16> {
        let (lo, hi) = self.range;
        let mut inner = self
            .inner
            .lock()
            .map_err(|e| anyhow!("port allocator mutex poisoned: {}", e))?;
        let span = (hi - lo + 1) as u32;
        for _ in 0..span {
            let candidate = inner.cursor;
            // Advance cursor for next call (wraps back to lo).
            inner.cursor = if inner.cursor >= hi {
                lo
            } else {
                inner.cursor + 1
            };

            if inner.leased.contains(&candidate) || inner.excluded.contains(&candidate) {
                continue;
            }
            if !is_port_free(candidate) {
                continue;
            }
            inner.leased.insert(candidate);
            return Ok(candidate);
        }
        Err(anyhow!(
            "no free port in range {}..={} (all leased or in use)",
            lo,
            hi
        ))
    }

    /// Acquires `n` distinct ports in one call. On any failure no partial
    /// state is leaked: every port already taken in this call is released.
    pub fn acquire_many(&self, n: usize) -> Result<Vec<u16>> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            match self.acquire() {
                Ok(p) => out.push(p),
                Err(e) => {
                    for p in &out {
                        let _ = self.release(*p);
                    }
                    return Err(e);
                }
            }
        }
        Ok(out)
    }

    /// Bierze KONKRETNY port jeśli wolny - używane przy respawn istniejącego
    /// serwisu, żeby zachować port który admin już widzi w GUI / DB.
    /// Port = atrybut serwisu, raz przyznany zostaje na całe życie wpisu w
    /// `services`. Bez tego allocator dawał kolejny port z cursora przy
    /// każdym respawn (5000 → 5001 → 5002 …) i `LiveHandlesCache` wskazywał
    /// na zwolnione porty.
    ///
    /// `preferred=None` → fallback na zwykły `acquire()` (świeży deploy bez
    /// zaalokowanego portu w DB). `Some(p)` z `p` poza zakresem `range`
    /// też idzie na fallback (np. legacy serwis zapisany przed zmianą
    /// `port_range` w configu).
    ///
    /// Bind probe: gdy port w zakresie ale aktualnie zajęty przez OBCY
    /// proces (sunshine, chrome, zombie z poprzedniej sesji), zwracamy
    /// `Err` żeby caller widział konflikt - nie próbujemy "po cichu"
    /// zmienić portu, bo to ten klasa bug.
    pub fn acquire_or_specific(&self, preferred: Option<u16>) -> Result<u16> {
        let Some(port) = preferred else {
            return self.acquire();
        };
        let (lo, hi) = self.range;
        if port < lo || port > hi {
            // Port poza pulą - admin musi przebudować serwis przy zmienionym
            // zakresie. Fallback na świeży acquire jako pragmatyczny ratunek.
            return self.acquire();
        }
        let mut inner = self
            .inner
            .lock()
            .map_err(|e| anyhow!("port allocator mutex poisoned: {}", e))?;
        if inner.excluded.contains(&port) {
            return Err(anyhow!(
                "port {port} jest na excluded list (zarezerwowany dla dashboard)"
            ));
        }
        // `leased` to znacznik "ten port nalezy do JAKIEGOS serwisu" -
        // boot pre-rezerwuje runtime_port kazdego wpisu, deploy() znaczy
        // przy alokacji. Respawn istniejacego serwisu prosi o swoj wlasny
        // port (preserved_port) ktory JUZ jest w leased. Idempotent OK,
        // realny konflikt z innym procesem wykryje is_port_free.
        if !is_port_free(port) {
            return Err(anyhow!(
                "port {port} zajęty przez inny proces - sprawdź `ss -tln` (nasz własny stary respawn? zombie?)"
            ));
        }
        inner.leased.insert(port);
        Ok(port)
    }

    /// Pre-rezerwuj port który już jest zapisany w DB jako `runtime_port`
    /// któregoś serwisu. Wywoływane przy boot tentaflow PRZED `auto_start_pinned`,
    /// żeby kolejne `acquire()` (świeże deployy w tej samej sesji) nie
    /// zaproponowały portu już przypisanego do istniejącego serwisu.
    pub fn reserve(&self, port: u16) -> Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|e| anyhow!("port allocator mutex poisoned: {}", e))?;
        inner.leased.insert(port);
        Ok(())
    }

    /// Returns the first port the next `acquire()` would hand out, WITHOUT
    /// leasing it - for showing a suggested free port in the deploy UI. Skips
    /// leased / excluded / OS-bound ports. Advisory only: the value may be taken
    /// by the time a deploy commits, so the deploy still re-allocates (and the
    /// shown-after-deploy port is authoritative).
    pub fn peek_free(&self) -> Option<u16> {
        let (lo, hi) = self.range;
        let inner = self.inner.lock().ok()?;
        (lo..=hi)
            .find(|c| !inner.leased.contains(c) && !inner.excluded.contains(c) && is_port_free(*c))
    }

    /// Releases a previously acquired port so future calls may hand it out
    /// again. Releasing an unleased port is a no-op (logged via Result Ok).
    pub fn release(&self, port: u16) -> Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|e| anyhow!("port allocator mutex poisoned: {}", e))?;
        inner.leased.remove(&port);
        Ok(())
    }
}

/// Probes whether a TCP port on 127.0.0.1 can be bound right now.
fn is_port_free(port: u16) -> bool {
    let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
    TcpListener::bind(addr).is_ok()
}
